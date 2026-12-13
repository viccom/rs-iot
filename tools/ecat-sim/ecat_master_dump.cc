// rs-iot EtherCAT differential oracle: a KickCAT C++ master that speaks the
// same Lane B UDS relay as the Rust plugin and dumps what it actually reads.
//
// This binary is test-only. It links KickCAT (CeCILL-C) but is never part of
// the rs-iot product; see docs/designs/2026-12-13-ethercat-integration-design.md
// section 6.2 and README third-party notices.
//
// Usage:
//   rs-ecat-master-dump --endpoint /tmp/.../relay.sock --out /tmp/.../master.txt
//
// Output format (one key=value per line, lowercase hex):
//   input=<bytes> output=<bytes> sdo1000=<u32-le-hex> sdo1018_1=<u32-le-hex>
//   sdo10f8=<u64-le-hex> sdo2002=<64-byte-hex>

#include <cerrno>
#include <chrono>
#include <cstring>
#include <fstream>
#include <iostream>
#include <memory>
#include <string>
#include <vector>

#include <sys/select.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#include "kickcat/AbstractSocket.h"
#include "kickcat/Bus.h"
#include "kickcat/Link.h"
#include "kickcat/SocketNull.h"

using namespace kickcat;
using namespace std::chrono_literals;

namespace
{
    class UdsSocket final : public AbstractSocket
    {
    public:
        explicit UdsSocket(std::string path) : path_(std::move(path)) {}

        void open(std::string const&) override
        {
            fd_ = ::socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
            if (fd_ < 0)
            {
                throw std::runtime_error(std::string("socket: ") + std::strerror(errno));
            }
            sockaddr_un addr{};
            addr.sun_family = AF_UNIX;
            if (path_.size() >= sizeof(addr.sun_path))
            {
                throw std::runtime_error("endpoint path too long");
            }
            std::strncpy(addr.sun_path, path_.c_str(), sizeof(addr.sun_path) - 1);
            if (::connect(fd_, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0)
            {
                throw std::runtime_error(std::string("connect ") + path_ + ": " + std::strerror(errno));
            }
        }

        void setTimeout(nanoseconds timeout) override
        {
            timeout_ = timeout;
        }

        void close() noexcept override
        {
            if (fd_ >= 0)
            {
                ::close(fd_);
                fd_ = -1;
            }
        }

        int32_t read(void* frame, int32_t frame_size) override
        {
            if (fd_ < 0)
            {
                return -ENOTCONN;
            }
            timeval tv{};
            if (timeout_.count() < 0)
            {
                tv.tv_sec = 0;
                tv.tv_usec = 0;
            }
            else
            {
                tv.tv_sec = static_cast<time_t>(duration_cast<seconds>(timeout_).count());
                tv.tv_usec = static_cast<suseconds_t>(
                    duration_cast<microseconds>(timeout_ - seconds(tv.tv_sec)).count());
            }
            fd_set rfds;
            FD_ZERO(&rfds);
            FD_SET(fd_, &rfds);
            int const r = ::select(fd_ + 1, &rfds, nullptr, nullptr, &tv);
            if (r == 0)
            {
                return 0;
            }
            if (r < 0)
            {
                return (errno == EINTR) ? 0 : -errno;
            }
            ssize_t const n = ::recv(fd_, frame, static_cast<size_t>(frame_size), 0);
            if (n == 0)
            {
                return -ENOTCONN;
            }
            return n < 0 ? -errno : static_cast<int32_t>(n);
        }

        int32_t write(void const* frame, int32_t frame_size) override
        {
            if (fd_ < 0)
            {
                return -ENOTCONN;
            }
            ssize_t const n = ::send(fd_, frame, static_cast<size_t>(frame_size), MSG_NOSIGNAL);
            return n < 0 ? -errno : static_cast<int32_t>(n);
        }

    private:
        std::string path_;
        int fd_{-1};
        nanoseconds timeout_{2ms};
    };

    std::string hex(uint8_t const* data, std::size_t n)
    {
        static char const* digits = "0123456789abcdef";
        std::string out;
        out.reserve(n * 2);
        for (std::size_t i = 0; i < n; ++i)
        {
            out.push_back(digits[data[i] >> 4]);
            out.push_back(digits[data[i] & 0x0F]);
        }
        return out;
    }

    std::vector<uint8_t> readSdo(Bus& bus, Slave& slave, uint16_t index, uint8_t sub, uint32_t size)
    {
        std::vector<uint8_t> out(size, 0);
        uint32_t got = size;
        bus.readSDO(slave, index, sub, Bus::Access::PARTIAL, out.data(), &got, 2s);
        out.resize(got);
        return out;
    }

    struct Args
    {
        std::string endpoint;
        std::string out;
    };

    Args parseArgs(int argc, char** argv)
    {
        Args a;
        for (int i = 1; i < argc; ++i)
        {
            std::string const key = argv[i];
            auto next = [&]() -> std::string {
                if (i + 1 >= argc)
                {
                    throw std::runtime_error("missing value for " + key);
                }
                return argv[++i];
            };
            if (key == "--endpoint")
            {
                a.endpoint = next();
            }
            else if (key == "--out")
            {
                a.out = next();
            }
            else
            {
                throw std::runtime_error("unknown argument: " + key);
            }
        }
        if (a.endpoint.empty() || a.out.empty())
        {
            throw std::runtime_error("--endpoint and --out are required");
        }
        return a;
    }
}

int main(int argc, char** argv)
{
    Args args;
    try
    {
        args = parseArgs(argc, argv);
    }
    catch (std::exception const& e)
    {
        std::cerr << e.what() << std::endl;
        return 2;
    }

    try
    {
        auto socket = std::make_shared<UdsSocket>(args.endpoint);
        socket->open("");
        auto link = std::make_shared<Link>(socket, std::make_shared<SocketNull>(), []() {});
        link->setTimeout(50ms); // relay + CI runner jitter; 2ms was too tight under load
        Bus bus(link);

        std::vector<uint8_t> iomap(4096, 0);
        bus.init(100ms);
        if (bus.slaves().size() != 1)
        {
            throw std::runtime_error("expected exactly one slave");
        }
        bus.createMapping(iomap.data(), iomap.size());

        auto cyclic = [&]() {
            auto noop = [](DatagramState const&) {};
            bus.processDataRead(noop);
            bus.processDataWrite(noop);
        };
        auto& slave = bus.slaves().at(0);
        for (int32_t i = 0; i < slave.output.bsize; ++i)
        {
            slave.output.data[i] = 0x55;
        }

        bus.requestState(State::SAFE_OP);
        bus.waitForState(State::SAFE_OP, 2s, cyclic);
        cyclic();
        bus.requestState(State::OPERATIONAL);
        bus.waitForState(State::OPERATIONAL, 2s, cyclic);
        for (int i = 0; i < 3; ++i)
        {
            cyclic();
        }

        std::ofstream out(args.out, std::ios::binary | std::ios::trunc);
        if (!out)
        {
            throw std::runtime_error("cannot open output file: " + args.out);
        }
        out << "input=" << hex(slave.input.data, static_cast<std::size_t>(slave.input.bsize)) << "\n";
        out << "output=" << hex(slave.output.data, static_cast<std::size_t>(slave.output.bsize)) << "\n";

        auto s1000 = readSdo(bus, slave, 0x1000, 0, 4);
        auto s1018 = readSdo(bus, slave, 0x1018, 1, 4);
        auto s10f8 = readSdo(bus, slave, 0x10F8, 0, 8);
        auto s2002 = readSdo(bus, slave, 0x2002, 0, 64);
        out << "sdo1000=" << hex(s1000.data(), s1000.size()) << "\n";
        out << "sdo1018_1=" << hex(s1018.data(), s1018.size()) << "\n";
        out << "sdo10f8=" << hex(s10f8.data(), s10f8.size()) << "\n";
        out << "sdo2002=" << hex(s2002.data(), s2002.size()) << "\n";
        out.flush();
        socket->close();
        return 0;
    }
    catch (std::exception const& e)
    {
        std::cerr << "master dump failed: " << e.what() << std::endl;
        return 1;
    }
}
