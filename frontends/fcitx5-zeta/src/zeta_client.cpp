#include "zeta_client.h"

#include <cerrno>
#include <cstdlib>
#include <cstring>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <unistd.h>

namespace zeta {

DaemonClient::DaemonClient() = default;

DaemonClient::~DaemonClient() { disconnect(); }

std::string DaemonClient::resolveSocketPath() const {
    if (const char *override_sock = std::getenv("ZETA_SOCKET")) {
        if (override_sock[0] != '\0') {
            return std::string(override_sock);
        }
    }
    if (const char *xdg = std::getenv("XDG_RUNTIME_DIR")) {
        if (xdg[0] != '\0') {
            return std::string(xdg) + "/zeta.sock";
        }
    }
    return "/tmp/zeta.sock";
}

void DaemonClient::disconnect() {
    if (fd_ >= 0) {
        ::close(fd_);
        fd_ = -1;
    }
    read_buf_.clear();
}

bool DaemonClient::ensureConnected() {
    if (fd_ >= 0) {
        return true;
    }

    int fd = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return false;
    }

    // Strict short timeout so Fcitx5 never stalls if daemon is down
    struct timeval tv {};
    tv.tv_sec = 0;
    tv.tv_usec = 120000; // 120ms
    ::setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    ::setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));

    std::string path = resolveSocketPath();
    struct sockaddr_un addr {};
    addr.sun_family = AF_UNIX;
    if (path.size() >= sizeof(addr.sun_path)) {
        ::close(fd);
        return false;
    }
    std::strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);

    if (::connect(fd, reinterpret_cast<struct sockaddr *>(&addr), sizeof(addr)) < 0) {
        ::close(fd);
        return false;
    }

    fd_ = fd;
    return true;
}

std::optional<nlohmann::json> DaemonClient::request(const nlohmann::json &req) {
    if (!ensureConnected()) {
        return std::nullopt;
    }

    std::string wire = req.dump();
    wire.push_back('\n');

    size_t sent = 0;
    while (sent < wire.size()) {
        ssize_t n = ::send(fd_, wire.data() + sent, wire.size() - sent, MSG_NOSIGNAL);
        if (n <= 0) {
            disconnect();
            return std::nullopt;
        }
        sent += static_cast<size_t>(n);
    }

    char tmp[4096];
    while (true) {
        auto nl = read_buf_.find('\n');
        if (nl != std::string::npos) {
            std::string line = read_buf_.substr(0, nl);
            read_buf_.erase(0, nl + 1);
            try {
                return nlohmann::json::parse(line);
            } catch (...) {
                return std::nullopt;
            }
        }
        ssize_t n = ::recv(fd_, tmp, sizeof(tmp), 0);
        if (n <= 0) {
            disconnect();
            return std::nullopt;
        }
        read_buf_.append(tmp, static_cast<size_t>(n));
    }
}

} // namespace zeta
