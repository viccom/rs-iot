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

#include <fcntl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <thread>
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
        /// 主站断开/写失败时**不**退出进程，而是丢弃这条连接等下一条。
        ///
        /// 缺省关闭 = 与上游 `network_simulator` 一致（主站走了仿真器也走），测试
        /// 靠重启工装进程来模拟「从站掉电再上电」。注入夹具必须打开它：block 模式
        /// 会把主站逼到重新建连（旧连接被关闭），若此时退出，测的就不是「主站从
        /// 背压里恢复」而是「夹具先死了」。语义等价于真实网段——线缆和从站不会
        /// 因为换了个主站进程就消失。
        void setSurviveDisconnect(bool on) { survive_disconnect_ = on; }

        /// 丢掉当前连接（写失败时用），保留监听 fd 等主站重连。
        void dropConnection()
        {
            if (accepted_ >= 0)
            {
                ::close(accepted_);
                accepted_ = -1;
            }
        }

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

        /// 非阻塞探测「主站**重新**连入」：换掉当前连接。
        ///
        /// 为什么需要：主站在链路故障后会重连（新建一个 socket），而工装只在启动时
        /// accept 一次。不接这个新连接的话，「注入 block/drop → 主站重连 → 解除注入」
        /// 这条恢复路径永远走不通——工装会一直对着一个主站已经废弃的连接收发。
        /// 语义等价于真实网卡：后到的链路层关联顶掉前一个。
        void pollReaccept()
        {
            if (fd_ < 0)
            {
                return;
            }
            timeval tv{0, 0};
            fd_set rfds;
            FD_ZERO(&rfds);
            FD_SET(fd_, &rfds);
            if (::select(fd_ + 1, &rfds, nullptr, nullptr, &tv) <= 0)
            {
                return;
            }
            int const fd = ::accept4(fd_, nullptr, nullptr, SOCK_CLOEXEC);
            if (fd < 0)
            {
                return;
            }
            if (accepted_ >= 0)
            {
                ::close(accepted_);
            }
            accepted_ = fd;
            std::cerr << "[relay] master (re)connected" << std::endl;
        }

        /// 单次非阻塞探测：主站已连上返回 true。
        ///
        /// 给「等主站的同时还要排控制面」用（见 main 里的等待循环）。没有它的话，
        /// 注入命令要等主站连上才会被处理，于是「主站一上来就面对坏链路」这类场景
        /// （从站从未到 OP、首拍就丢帧）根本构造不出来。
        bool pollAcceptMaster()
        {
            timeval tv{0, 0};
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
            return false;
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
                // 主站断开。缺省结束整个仿真进程，让上层（测试）决定重启；
                // 注入模式下只丢连接，等主站重连（见 setSurviveDisconnect）。
                if (survive_disconnect_)
                {
                    std::cerr << "[relay] master disconnected, waiting for reconnect" << std::endl;
                    dropConnection();
                    return 0;
                }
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
        ///
        /// 返回 `0` = 这一帧被**丢弃**（对端接收缓冲满 / 连接已换）。真网卡在接收侧
        /// 来不及收时就是丢帧 + 错误计数，而不是把驱动它的进程干掉；注入 block 模式
        /// 时主站的读侧停摆，回投必然撞 EAGAIN/ENOBUFS，此时必须继续活着。
        int32_t sendBack(uint8_t* frame, int32_t len)
        {
            markReturnedBySlave(frame, len);
            int32_t const n = write(frame, len);
            if (n < 0 and (n == -EAGAIN or n == -EWOULDBLOCK or n == -ENOBUFS))
            {
                return 0;   // 丢这一帧；主站侧表现为该拍 WKC 缺失/超时，可观测
            }
            if (n < 0 and n == -ENOTCONN)
            {
                // 主站已经换连接（重连中）：丢这一帧，等 pollReaccept 接新的。
                dropConnection();
                return 0;
            }
            return n;
        }

    private:
        int fd_{-1};
        int accepted_{-1};
        bool survive_disconnect_{false};
        timeval so_timeout_{0, 100000};
    };

    /// 运行期故障注入模式（控制通道设置）。每个值对应一种**现场真实存在**的坏法：
    enum class Mode
    {
        Normal,      // 正常：帧过 ESC，回投（WKC 由从站累加）
        Passthrough, // 不过 ESC 直接回投 ⇒ 从站一个都没命中 ⇒ **WKC = 0**
        Drop,        // 收下不回投 ⇒ 主站帧**超时**（PDU timeout）
        Block,       // 不再从 socket 读 ⇒ 主站发送侧缓冲满 ⇒ **EAGAIN/ENOBUFS 风暴**
    };

    /// 带外控制通道（纯文本行协议，SOCK_STREAM）。
    ///
    /// 协议：一行一命令，处理完回一行 `ok <echo>`（未知命令回 `err <echo>`）。
    ///   mode normal|passthrough|drop|block   切换故障注入模式
    ///   holdesm 0|1                       1 = 冻结从站的 AL 状态机（不再
    ///     `slave->routine()`）⇒ 从站对主站的状态迁移请求**完全不响应**，永远停在
    ///     当前状态。这是设计 §6.3.5「从站未到 OP」的现场形态（从站在做内部自检 /
    ///     固件卡住 / 需要人工复位才能进 OP）。
    ///
    ///     为什么不是「只跳过 validateOutputData 让 SAFE-OP 拒绝进 OP」：那样依赖
    ///     KickCAT `PDO::hasOutput()` 的内部判定，而它读的是从站自己 PDO 对象里的
    ///     SM 类型，不是主站写进 ESC 寄存器的配置——实测该夹具下 `hasOutput()` 为
    ///     假，从站照样进 OP。注入要的是「状态不变」这个**可观测结果**，不是猜
    ///     对端内部条件。
    ///   ping                                 探活
    ///
    /// 只监听、只改这几个 bool，不碰 EtherCAT 语义 —— relay 依然是「零语义搬运工」，
    /// 注入的是**链路/从站行为**，不是伪造主站响应。
    class ControlSocket
    {
    public:
        void openEndpoint(std::string const& path)
        {
            if (path.empty())
            {
                return;
            }
            fd_ = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
            if (fd_ < 0)
            {
                throw std::runtime_error(std::string("control socket: ") + std::strerror(errno));
            }
            sockaddr_un addr{};
            addr.sun_family = AF_UNIX;
            if (path.size() >= sizeof(addr.sun_path))
            {
                throw std::runtime_error("control path too long: " + path);
            }
            std::strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);
            ::unlink(path.c_str());
            if (::bind(fd_, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0)
            {
                throw std::runtime_error(std::string("bind control ") + path + ": " + std::strerror(errno));
            }
            if (::listen(fd_, 2) != 0)
            {
                throw std::runtime_error(std::string("listen control: ") + std::strerror(errno));
            }
            // 非阻塞 accept/read：控制面绝不能挡住数据面的一拍。
            ::fcntl(fd_, F_SETFL, ::fcntl(fd_, F_GETFL) | O_NONBLOCK);
            std::cerr << "[relay] control listening on " << path << std::endl;
        }

        /// 排空待处理命令。无连接/无数据时立刻返回。
        void drain(Mode& mode, bool& hold_esm)
        {
            acceptPending();
            while (client_ >= 0)
            {
                // 逐字节读到 \n：命令很短且低频，不值得上缓冲管理。
                char c = 0;
                ssize_t const n = ::recv(client_, &c, 1, 0);
                if (n == 0)
                {
                    closeClient();
                    break;
                }
                if (n < 0)
                {
                    if (errno == EINTR)
                    {
                        continue;
                    }
                    break;   // EAGAIN = 暂无数据；ECONNRESET 等 = 断开
                }
                if (c != '\n')
                {
                    line_.push_back(c);
                    if (line_.size() > 256)
                    {
                        line_.clear();
                    }
                    continue;
                }
                handle(line_, mode, hold_esm);
                line_.clear();
            }
        }

    private:
        void acceptPending()
        {
            while (true)
            {
                int const fd = ::accept4(fd_, nullptr, nullptr, SOCK_CLOEXEC | SOCK_NONBLOCK);
                if (fd < 0)
                {
                    return;   // EAGAIN：没有新连接（已有连接则保留）
                }
                if (client_ >= 0)
                {
                    ::close(client_);   // 只留最新一个测试客户端
                }
                client_ = fd;
            }
        }

        void closeClient()
        {
            if (client_ >= 0)
            {
                ::close(client_);
                client_ = -1;
            }
        }

        void handle(std::string const& raw, Mode& mode, bool& hold_esm)
        {
            std::istringstream in(raw);
            std::string verb;
            in >> verb;
            bool okay = false;

            if (verb == "mode")
            {
                std::string want;
                in >> want;
                if      (want == "normal")      { mode = Mode::Normal;      okay = true; }
                else if (want == "passthrough") { mode = Mode::Passthrough; okay = true; }
                else if (want == "drop")        { mode = Mode::Drop;        okay = true; }
                else if (want == "block")       { mode = Mode::Block;       okay = true; }
            }
            else if (verb == "holdesm")
            {
                int v = 0;
                if (in >> v)
                {
                    hold_esm = (v != 0);
                    okay = true;
                }
            }
            else if (verb == "ping")
            {
                okay = true;
            }

            if (client_ >= 0)
            {
                std::string const reply = (okay ? "ok " : "err ") + raw + "\n";
                ssize_t const sent = ::send(client_, reply.data(), reply.size(), MSG_NOSIGNAL);
                (void)sent;   // 客户端可能已经走了；数据面继续
            }
            std::cerr << "[relay] control: " << raw << " -> " << (okay ? "ok" : "err") << std::endl;
        }

        int         fd_{-1};
        int         client_{-1};
        std::string line_;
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
        // 带外故障注入控制套接字路径（空 = 关闭）。设计 §6.3.5 的三类错误注入
        // （WKC 不符 / 帧超时 / 从站未到 OP）必须能**运行中**开关，因此不能做成
        // 启动参数；同时刻意**不**复用 KickCAT 自带的 `--control` 共享内存通道——
        // 那要求我们镜像 `ControlChannel::Storage` 里 LockedRing 的 C++ 内部布局与
        // 进程共享 pthread 原语（设计 §2.3 已警告过该 ABI 风险）。这里是一条纯文本
        // UDS，只搬命令，零 ABI 耦合。
        std::string control;
        // 主站断开后工装不退（注入夹具需要；缺省关，保持与上游仿真器一致）。
        bool survive_disconnect = false;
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
                else if (a == "--control")    { o.control = next(a); }
                else if (a == "--survive-disconnect") { o.survive_disconnect = true; }
                else if (a == "--help" || a == "-h")
                {
                    std::cout << "usage: rs-ecat-relay --endpoint <uds> --slave <json> "
                                 "[--slave <json>...] [--idle-ms <n>] [--quit-after <s>] "
                                 "[--iter <frames>] [--dump <path> [--dump-len n] [--dump-every n]] "
                                 "[--control <uds-path>] [--survive-disconnect]\n";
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

    // 故障注入状态（见 ControlSocket 的注释）。刻意只有两个变量：注入的面越窄，
    // 「测的其实是夹具」这种风险越小。
    //
    // 控制面**必须**在 accept 数据面连接之前就绪：注入通道的用途之一就是在主站
    // 还没上来时先把链路设成坏的状态（否则「从站从未到达 OP」这类场景根本造不出来），
    // 而且它不该依赖 EtherCAT 侧的任何进度。
    ControlSocket control;
    try
    {
        control.openEndpoint(opts.control);
    }
    catch (std::exception const& e)
    {
        std::cerr << "[relay] control: " << e.what() << std::endl;
        return 1;
    }
    Mode mode = Mode::Normal;
    bool hold_esm = false;

    RelaySocket socket;
    // 有注入通道 = 测试要在运行中反复制造/解除故障，主站必然重连 ⇒ 工装必须活着。
    socket.setSurviveDisconnect(opts.survive_disconnect or not opts.control.empty());
    try
    {
        socket.openEndpoint(opts.endpoint);
        socket.setTimeout(opts.idle);
        // 等主站期间也要排控制面，让「主站还没上来就先把链路设坏」可表达。
        while (running and not socket.pollAcceptMaster())
        {
            control.drain(mode, hold_esm);
            std::this_thread::sleep_for(1ms);
        }
        if (not running)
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

    // 故障注入状态（见 ControlSocket 的注释）。刻意只有两个变量：注入的面越窄，
    // 「测的其实是夹具」这种风险越小。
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

        // 控制面先排空：注入开关必须在下一拍生效，否则测试要盲等。
        control.drain(mode, hold_esm);

        // Block：连 socket.read 都不做 ⇒ 内核接收缓冲不被消费，主站侧的
        // SOCK_SEQPACKET 发送缓冲随之打满，send 返回 EAGAIN/ENOBUFS。
        // 这正是设计 §6.3.5 要的「-EAGAIN 风暴」，且是**从主站真实发送路径**上
        // 逼出来的，不是我们伪造的错误码。
        if (mode == Mode::Block)
        {
            // 只挡「消费主站发来的帧」这一件事；控制面与重连必须照常服务，
            // 否则注入解除后主站的新连接永远接不上（见 pollReaccept）。
            control.drain(mode, hold_esm);
            socket.pollReaccept();
            std::this_thread::sleep_for(1ms);
            continue;
        }

        Frame frame;
        int32_t const n = socket.read(frame.data(), ETH_MAX_SIZE);
        if (n <= 0)
        {
            // 空拍才有空闲去接「主站重连」——数据面繁忙时不插队。
            socket.pollReaccept();
        }
        if (n > 0)
        {
            if (mode == Mode::Passthrough)
            {
                // 不过 ESC 直接回投：没有任何从站累加 WKC ⇒ **WKC = 0**。
                // 等价于「线上有帧、但从站全部旁路」（背板松动 / ESC 未上电）。
                // 只发一次：`sendBack` 有副作用（写 socket + 改 MAC），
                // 为了打日志再调一次等于把同一帧投两遍。
                int32_t const sent = socket.sendBack(frame.data(), n);
                if (sent < 0)
                {
                    // 到这一步只剩「连接真的没了」（工装自己的错），仍不当致命：
                    // 记一条日志后丢掉连接，等主站重连。
                    std::cerr << "[relay] send back failed (errno " << -sent
                              << "), dropping connection" << std::endl;
                    socket.dropConnection();
                    continue;
                }
                continue;
            }

            if (mode == Mode::Drop)
            {
                // 收下不回投 ⇒ 主站等不到回帧 ⇒ PDU **超时**。
                // 不做 sendBack，也不推进从站（真链路断了从站也看不到帧）。
                socket.pollReaccept();
                continue;
            }

            if (network.route(frame, false))
            {
                int32_t const sent = socket.sendBack(frame.data(), n);
                if (sent < 0)
                {
                    std::cerr << "[relay] send back failed (errno " << -sent
                              << "), dropping connection" << std::endl;
                    socket.dropConnection();
                    continue;
                }
            }
            // route 返回 false：帧被 ESC 判定销毁（循环标志已置位），不回投。

            for (auto& s : slaves)
            {
                // hold_esm：整个 ESM 不推进 ⇒ AL_STATUS 停在请求前的状态，
                // 主站的 into_op 只能等到状态迁移超时。
                if (not hold_esm)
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
