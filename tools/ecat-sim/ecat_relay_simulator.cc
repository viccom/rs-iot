// rs-iot EtherCAT 测试工装：KickCAT 从站仿真的无 root relay 对端（Lane B）。
//
// 设计依据：docs/designs/2026-12-13-ethercat-integration-design.md §6.1 Lane B。
// 与上游 `simulation/network_simulator.cc` 的关系：**只链 KickCAT 公共 API**
// （kickcat / kickcat_simulation），不复制其源码、不改动其仓库；本文件是 rs-iot
// 侧的独立实现，把「物理层」从 raw socket 换成 UDS SOCK_SEQPACKET，其余从站行为
// 与上游仿真器逐项对齐（帧路由 / 输入滚动模式 / 输出校验 / ESM 推进）。
//
// 许可：KickCAT 为 CeCILL-C，仅作为测试对端静态链接进本工装二进制；rs-iot 产品
// 二进制不含任何 KickCAT 代码。详见 README 第三方声明。
//
// 用法：
//   rs-ecat-relay --endpoint <uds-path> --slave <slave.json> [--slave <slave.json> ...]
//                 [--idle-ms <n>] [--quit-after <s>] [--iter <frames>]
//
// 帧协议：一帧一消息（SOCK_SEQPACKET 自动保边界），不带 FCS，≤ ETH_MAX_SIZE。

#include <algorithm>
#include <csignal>
#include <cstring>
#include <chrono>
#include <fstream>
#include <iostream>
#include <numeric>
#include <sstream>
#include <string>
#include <vector>

#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include "kickcat/AbstractSocket.h"
#include "kickcat/EmulatedNetwork.h"
#include "kickcat/Frame.h"
#include "kickcat/OS/Time.h"
#include "kickcat/simulation/SimulatedSlave.h"

using namespace kickcat;
using namespace std::chrono_literals;

namespace
{
    volatile std::sig_atomic_t running = 1;
    void onSignal(int) { running = 0; }

    /// 真 ESC 的第一台从站会把源 MAC 的 U/L 位（首字节 bit1）置 1 后回帧；
    /// KickCAT 仿真器不改 MAC，因此 relay 必须自己做这件事，否则主站
    /// （ethercrab）会把「源地址等于自己」的回帧整批丢弃。
    void markReturnedBySlave(uint8_t* frame, int32_t len)
    {
        if (len < 14)
        {
            return;  // 非完整 Ethernet 头，交回主站自行判定
        }
        frame[6] |= 0x02;  // 源 MAC 首字节（dest[0..6) 之后）
    }

    /// 对端真相落盘（写路径 e2e 的判据来源）。
    ///
    /// 格式（每从站一行）：`<index> <input_hex> <output_hex>`，全小写、无前缀。
    ///
    /// 为什么用 temp + rename 而不是直接写：Rust 侧是在总线跑着的时候并发读这个文件，
    /// 直接 truncate+write 会读到半行甚至空文件，于是「写命令没生效」和「读到撕裂的
    /// 快照」两种情况无法区分——后者会把一个真绿的实现测成假红。rename(2) 在同一文件
    /// 系统内是原子的，读者要么看到完整的旧快照、要么看到完整的新快照。
    class SnapshotDump
    {
    public:
        void openEndpoint(std::string const& path)
        {
            if (path.empty())
            {
                return;
            }
            path_    = path;
            tmpPath_ = path + ".tmp";
            ready_   = true;
        }

        /// 落一次盘。`len` 是每个方向截取的字节数（PDO_MAX_SIZE 全量 4 KB hex 太大，
        /// 且尾部是未映射的填充，对判据没有意义）。
        void write(std::vector<sim::SimulatedSlave> const& slaves, uint32_t len)
        {
            if (not ready_)
            {
                return;
            }
            std::ostringstream body;
            for (std::size_t i = 0; i < slaves.size(); ++i)
            {
                auto const& in  = slaves[i].input;
                auto const& out = slaves[i].output;
                body << i << ' ' << hex(in, len) << ' ' << hex(out, len) << '\n';
            }
            std::ofstream f(tmpPath_, std::ios::binary | std::ios::trunc);
            if (not f)
            {
                return;  // 落盘失败不影响仿真本身（夹具是观测面，不是数据面）
            }
            f << body.str();
            f.flush();
            f.close();
            ::rename(tmpPath_.c_str(), path_.c_str());
        }

    private:
        static std::string hex(std::vector<uint8_t> const& buf, uint32_t len)
        {
            static char const* digits = "0123456789abcdef";
            std::string text;
            std::size_t const n = std::min<std::size_t>(buf.size(), len);
            text.reserve(n * 2);
            for (std::size_t i = 0; i < n; ++i)
            {
                text.push_back(digits[buf[i] >> 4]);
                text.push_back(digits[buf[i] & 0x0F]);
            }
            return text;
        }

        bool        ready_{false};
        std::string path_;
        std::string tmpPath_;
    };

    /// UDS SOCK_SEQPACKET 对端：对 KickCAT 仿真内核而言它就是一块「网卡」。
    class RelaySocket final : public AbstractSocket
    {
    public:
        void openEndpoint(std::string const& path)
        {
            fd_ = ::socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
            if (fd_ < 0)
            {
                throw std::runtime_error(std::string("socket: ") + std::strerror(errno));
            }

            sockaddr_un addr{};
            addr.sun_family = AF_UNIX;
            if (path.size() >= sizeof(addr.sun_path))
            {
                throw std::runtime_error("relay endpoint path too long: " + path);
            }
            std::strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);

            // 先移除陈旧套接字（同一 endpoint 重跑时 bind 会 EADDRINUSE）。
            ::unlink(path.c_str());
            if (::bind(fd_, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0)
            {
                throw std::runtime_error(std::string("bind ") + path + ": " + std::strerror(errno));
            }
            if (::listen(fd_, 1) != 0)
            {
                throw std::runtime_error(std::string("listen: ") + std::strerror(errno));
            }
            std::cerr << "[relay] listening on " << path << std::endl;
        }

        /// 等待主站连入。false = 被信号打断（优雅退出）。
        bool acceptMaster()
        {
            while (running)
            {
                timeval tv{1, 0};
                fd_set rfds;
                FD_ZERO(&rfds);
                FD_SET(fd_, &rfds);
                int const r = ::select(fd_ + 1, &rfds, nullptr, nullptr, &tv);
                if (r > 0)
                {
                    accepted_ = ::accept4(fd_, nullptr, nullptr, SOCK_CLOEXEC);
                    if (accepted_ < 0)
                    {
                        throw std::runtime_error(std::string("accept: ") + std::strerror(errno));
                    }
                    std::cerr << "[relay] master connected" << std::endl;
                    return true;
                }
                if (r < 0 && errno != EINTR)
                {
                    throw std::runtime_error(std::string("select(listen): ") + std::strerror(errno));
                }
            }
            return false;
        }

        void open(std::string const&) override {}
        void close() noexcept override
        {
            if (accepted_ >= 0) { ::close(accepted_); accepted_ = -1; }
            if (fd_ >= 0)       { ::close(fd_);       fd_ = -1; }
        }

        void setTimeout(nanoseconds timeout) override
        {
            timeval tv{};
            if (timeout.count() < 0)
            {
                timeout = nanoseconds::zero();
            }
            tv.tv_sec  = duration_cast<seconds>(timeout).count();
            tv.tv_usec = duration_cast<microseconds>(timeout - seconds(tv.tv_sec)).count();
            so_timeout_ = tv;
        }

        int32_t read(void* frame, int32_t frame_size) override
        {
            int const src = (accepted_ >= 0) ? accepted_ : fd_;
            if (src < 0)
            {
                return -ENOTCONN;
            }
            timeval tv = so_timeout_;  // select(2) 可能就地改写超时结构
            fd_set rfds;
            FD_ZERO(&rfds);
            FD_SET(src, &rfds);
            int const r = ::select(src + 1, &rfds, nullptr, nullptr, &tv);
            if (r == 0)
            {
                return 0;   // 超时：上游仿真循环把 <=0 当「本轮无帧」
            }
            if (r < 0)
            {
                return (errno == EINTR) ? 0 : -errno;
            }
            ssize_t const n = ::recv(src, frame, static_cast<size_t>(frame_size), 0);
            if (n == 0)
            {
                // 主站断开：结束整个仿真进程，让上层（测试）决定重启。
                running = 0;
                return 0;
            }
            return n < 0 ? -errno : static_cast<int32_t>(n);
        }

        int32_t write(void const* frame, int32_t frame_size) override
        {
            if (accepted_ < 0)
            {
                return -ENOTCONN;
            }
            ssize_t const n = ::send(accepted_, frame, static_cast<size_t>(frame_size), MSG_NOSIGNAL);
            return n < 0 ? -errno : static_cast<int32_t>(n);
        }

        /// 把 route 后的帧原路回投（relay 是单端口，不做冗余环）。
        /// 真 ESC 会翻转源 MAC 的 U/L 位，此处等价补齐。
        int32_t sendBack(uint8_t* frame, int32_t len)
        {
            markReturnedBySlave(frame, len);
            return write(frame, len);
        }

    private:
        int fd_{-1};
        int accepted_{-1};
        timeval so_timeout_{0, 100000};
    };

    struct Options
    {
        std::string endpoint;
        std::vector<std::string> slave_configs;
        nanoseconds idle{1ms};
        double quit_after = -1.0;
        // 输入区滚动模式的换档周期（帧数）。默认 1000 与上游一致；测试用 16 让
        // 「值确实在变」这条断言在亚秒级成立，否则门禁测试要白等 1000 帧。
        uint32_t iter = 1000;
        // 对端真相落盘路径（空 = 关闭）。写路径 e2e 必须从**对端侧**确认数据到达，
        // 只看主站自己的缓存等于「自己发给自己看」，证不了任何东西（设计 §6.3.2）。
        std::string dump;
        // 每个方向落盘多少字节（PDO_MAX_SIZE 全量 hex 太大；测试用 64 足够覆盖点表）。
        uint32_t dump_len = 64;
        // 每多少帧落一次盘（1 = 每帧；长跑夹具可调大减少 IO）。
        uint32_t dump_every = 1;
    };

    bool parseArgs(int argc, char** argv, Options& o)
    {
        for (int i = 1; i < argc; ++i)
        {
            std::string const a = argv[i];
            auto next = [&](std::string const& name) -> std::string
            {
                if (i + 1 >= argc)
                {
                    throw std::runtime_error("missing value for " + name);
                }
                return argv[++i];
            };
            try
            {
                if      (a == "--endpoint")   { o.endpoint = next(a); }
                else if (a == "--slave")      { o.slave_configs.push_back(next(a)); }
                else if (a == "--idle-ms")    { o.idle = milliseconds(std::stoi(next(a))); }
                else if (a == "--quit-after") { o.quit_after = std::stod(next(a)); }
                else if (a == "--iter")       { o.iter = static_cast<uint32_t>(std::stoul(next(a))); }
                else if (a == "--dump")       { o.dump = next(a); }
                else if (a == "--dump-len")   { o.dump_len = static_cast<uint32_t>(std::stoul(next(a))); }
                else if (a == "--dump-every") { o.dump_every = static_cast<uint32_t>(std::stoul(next(a))); }
                else if (a == "--help" || a == "-h")
                {
                    std::cout << "usage: rs-ecat-relay --endpoint <uds> --slave <json> "
                                 "[--slave <json>...] [--idle-ms <n>] [--quit-after <s>] "
                                 "[--iter <frames>] [--dump <path> [--dump-len n] [--dump-every n]]\n";
                    return false;
                }
                else
                {
                    throw std::runtime_error("unknown argument: " + a);
                }
            }
            catch (std::exception const& e)
            {
                std::cerr << "argument error: " << e.what() << std::endl;
                return false;
            }
        }
    if (o.iter == 0)
    {
        std::cerr << "--iter must be >= 1" << std::endl;
        return false;
    }
    if (o.endpoint.empty() or o.slave_configs.empty())
        {
            std::cerr << "--endpoint and at least one --slave are required" << std::endl;
            return false;
        }
        return true;
    }
}

int main(int argc, char** argv)
{
    std::signal(SIGINT,  onSignal);
    std::signal(SIGTERM, onSignal);

    Options opts;
    try
    {
        if (not parseArgs(argc, argv, opts))
        {
            return 1;
        }
    }
    catch (std::exception const& e)
    {
        std::cerr << e.what() << std::endl;
        return 1;
    }

    std::vector<sim::SimulatedSlave> slaves;
    try
    {
        for (auto const& cfg : opts.slave_configs)
        {
            slaves.push_back(sim::buildSlave(cfg));
        }
    }
    catch (std::exception const& e)
    {
        std::cerr << "[relay] failed to build slave: " << e.what() << std::endl;
        return 1;
    }

    std::vector<EmulatedESC*> esc_ptrs;
    esc_ptrs.reserve(slaves.size());
    for (auto& s : slaves)
    {
        esc_ptrs.push_back(s.esc.get());
    }
    EmulatedNetwork network(std::move(esc_ptrs));

    RelaySocket socket;
    try
    {
        socket.openEndpoint(opts.endpoint);
        socket.setTimeout(opts.idle);
        if (not socket.acceptMaster())
        {
            std::cerr << "[relay] interrupted before master connected" << std::endl;
            return 1;
        }
    }
    catch (std::exception const& e)
    {
        std::cerr << "[relay] " << e.what() << std::endl;
        return 1;
    }

    for (auto& s : slaves)
    {
        s.slave->start();
    }
    std::cerr << "[relay] " << slaves.size() << " slave(s) up, routing frames" << std::endl;

    SnapshotDump dump;
    dump.openEndpoint(opts.dump);
    uint32_t dump_counter = 0;

    // 与上游 network_simulator 一致：输入区每 ITER 帧换一档滚动模式，
    // 让「读到对端值」成为可断言的真值，而不是恒定的 0。
    uint8_t current_value = 0x11;
    uint32_t iteration_counter = 0;
    const uint32_t ITER = opts.iter;
    auto const started = std::chrono::steady_clock::now();

    int exit_code = 0;
    while (running)
    {
        if (opts.quit_after > 0 and
            std::chrono::duration<double>(std::chrono::steady_clock::now() - started).count() >= opts.quit_after)
        {
            std::cerr << "[relay] --quit-after elapsed, exiting" << std::endl;
            break;
        }

        Frame frame;
        int32_t const n = socket.read(frame.data(), ETH_MAX_SIZE);
        if (n > 0)
        {
            if (network.route(frame, false))
            {
                if (socket.sendBack(frame.data(), n) < 0)
                {
                    std::cerr << "[relay] send back failed, exiting" << std::endl;
                    exit_code = -2;
                    break;
                }
            }
            // route 返回 false：帧被 ESC 判定销毁（循环标志已置位），不回投。

            for (auto& s : slaves)
            {
                s.slave->routine();
                if (s.slave->state() == State::SAFE_OP)
                {
                    bool const written = std::any_of(s.output.begin(), s.output.end(),
                        [](uint8_t b) { return b != 0xFF; });
                    if (written)
                    {
                        s.slave->validateOutputData();
                    }
                }
                if (not s.device)
                {
                    std::fill(s.input.begin(), s.input.end(), current_value);
                }
            }

            // 对端快照落盘（写路径 e2e 从这里是**从站实际收到/发出**的字节取证）。
            if (opts.dump_every > 0 and ++dump_counter >= opts.dump_every)
            {
                dump_counter = 0;
                dump.write(slaves, opts.dump_len);
            }

            if (++iteration_counter >= ITER)
            {
                iteration_counter = 0;
                current_value = (current_value == 0xFF) ? 0x00 : static_cast<uint8_t>(current_value + 0x11);
            }
        }
    }

    socket.close();
    std::cerr << "[relay] stopped (exit " << exit_code << ")" << std::endl;
    return exit_code;
}
