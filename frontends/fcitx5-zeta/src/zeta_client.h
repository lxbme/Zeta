#pragma once

#include <nlohmann/json.hpp>
#include <optional>
#include <string>

namespace zeta {

class DaemonClient {
public:
    DaemonClient();
    ~DaemonClient();

    DaemonClient(const DaemonClient &) = delete;
    DaemonClient &operator=(const DaemonClient &) = delete;

    /// Sends a single NDJSON request to zeta-daemon and waits briefly for a reply.
    /// Returns std::nullopt on disconnect/timeout so Fcitx5 never hangs.
    std::optional<nlohmann::json> request(const nlohmann::json &req);

    void disconnect();

private:
    bool ensureConnected();
    std::string resolveSocketPath() const;

    int fd_ = -1;
    std::string read_buf_;
};

} // namespace zeta
