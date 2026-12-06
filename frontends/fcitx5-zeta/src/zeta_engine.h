#pragma once

#include "zeta_client.h"

#include <fcitx-utils/eventloopinterface.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>
#include <memory>
#include <string>

namespace zeta {

class ZetaEngine final : public fcitx::InputMethodEngine {
public:
    explicit ZetaEngine(fcitx::Instance *instance);
    ~ZetaEngine() override = default;

    void activate(const fcitx::InputMethodEntry &entry,
                  fcitx::InputContextEvent &event) override;
    void reset(const fcitx::InputMethodEntry &entry,
               fcitx::InputContextEvent &event) override;
    void keyEvent(const fcitx::InputMethodEntry &entry,
                  fcitx::KeyEvent &keyEvent) override;
    std::string subMode(const fcitx::InputMethodEntry &entry,
                        fcitx::InputContext &inputContext) override;

    void commitCandidateText(fcitx::InputContext *ic, const std::string &text);

private:
    std::string sessionIdFor(fcitx::InputContext *ic) const;
    std::optional<std::string> surroundingBeforeFor(fcitx::InputContext *ic) const;
    void applyPreeditUpdate(fcitx::InputContext *ic, const nlohmann::json &payload);
    void applyCandidateBar(fcitx::InputContext *ic, const nlohmann::json &payload);
    void applyDeleteAndCommit(fcitx::InputContext *ic, int del_chars, const std::string &text);
    void clearPanel(fcitx::InputContext *ic);
    void scheduleAsyncPoll(fcitx::InputContext *ic, const std::string &session_id,
                           uint64_t revision);
    void scheduleSemanticPoll(fcitx::InputContext *ic, const std::string &session_id,
                              uint64_t revision, int remaining_ticks);

    fcitx::Instance *instance_;
    DaemonClient client_;
    std::string last_mode_badge_ = "Zeta";
    std::unique_ptr<fcitx::EventSourceTime> async_poll_timer_;
    std::unique_ptr<fcitx::EventSourceTime> semantic_poll_timer_;
};

class ZetaFactory final : public fcitx::AddonFactory {
public:
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new ZetaEngine(manager->instance());
    }
};

} // namespace zeta
