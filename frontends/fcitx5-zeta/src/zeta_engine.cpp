#include "zeta_engine.h"

#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/keysym.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputpanel.h>
#include <fcitx/surroundingtext.h>
#include <fcitx/text.h>
#include <fcitx/userinterface.h>

#include <cstdio>
#include <nlohmann/json.hpp>

namespace zeta {

namespace {

class ZetaCandidateWord final : public fcitx::CandidateWord {
public:
    ZetaCandidateWord(ZetaEngine *engine, std::string text, std::string comment)
        : engine_(engine), raw_text_(std::move(text)) {
        setText(fcitx::Text(raw_text_));
        if (!comment.empty()) {
            setComment(fcitx::Text(comment));
        }
    }

    void select(fcitx::InputContext *ic) const override {
        engine_->commitCandidateText(ic, raw_text_);
    }

private:
    ZetaEngine *engine_;
    std::string raw_text_;
};

} // namespace

ZetaEngine::ZetaEngine(fcitx::Instance *instance) : instance_(instance) {}

std::string ZetaEngine::sessionIdFor(fcitx::InputContext *ic) const {
    const auto &uuid = ic->uuid();
    char buf[33];
    for (size_t i = 0; i < uuid.size(); ++i) {
        std::snprintf(buf + i * 2, 3, "%02x", uuid[i]);
    }
    buf[32] = '\0';
    return std::string(buf);
}

std::optional<std::string> ZetaEngine::surroundingBeforeFor(fcitx::InputContext *ic) const {
    if (!ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) {
        return std::nullopt;
    }
    const auto &st = ic->surroundingText();
    if (!st.isValid() || st.text().empty()) {
        return std::nullopt;
    }
    const std::string &full = st.text();
    auto cursor = st.cursor();
    if (cursor == 0) {
        return std::nullopt;
    }
    auto byte_pos = fcitx::utf8::ncharByteLength(full.begin(), cursor);
    if (byte_pos > full.size()) {
        byte_pos = full.size();
    }
    return full.substr(0, byte_pos);
}

void ZetaEngine::activate(const fcitx::InputMethodEntry &,
                          fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    nlohmann::json req = {
        {"op", "focus_in"},
        {"session_id", sessionIdFor(ic)},
        {"app_class", ic->program()},
        {"app_title", ""},
    };
    client_.request(req);
}

void ZetaEngine::reset(const fcitx::InputMethodEntry &,
                       fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    async_poll_timer_.reset();
    clearPanel(ic);
    nlohmann::json req = {
        {"op", "reset"},
        {"session_id", sessionIdFor(ic)},
    };
    client_.request(req);
}

std::string ZetaEngine::subMode(const fcitx::InputMethodEntry &,
                                fcitx::InputContext &) {
    return last_mode_badge_;
}

void ZetaEngine::commitCandidateText(fcitx::InputContext *ic, const std::string &text) {
    async_poll_timer_.reset();
    clearPanel(ic);
    ic->commitString(text);
    nlohmann::json req = {
        {"op", "reset"},
        {"session_id", sessionIdFor(ic)},
    };
    client_.request(req);
}

void ZetaEngine::clearPanel(fcitx::InputContext *ic) {
    auto &panel = ic->inputPanel();
    panel.reset();
    ic->updatePreedit();
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

void ZetaEngine::applyPreeditUpdate(fcitx::InputContext *ic, const nlohmann::json &payload) {
    std::string preedit = payload.value("preedit", "");
    if (preedit.empty()) {
        clearPanel(ic);
        return;
    }

    last_mode_badge_ = payload.value("mode_badge", "Zeta");
    auto &panel = ic->inputPanel();
    panel.reset();

    fcitx::Text preedit_text(preedit);
    preedit_text.setCursor(static_cast<int>(preedit.size()));
    if (ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit)) {
        panel.setClientPreedit(preedit_text);
    } else {
        panel.setPreedit(preedit_text);
    }
    panel.setAuxUp(fcitx::Text("[" + last_mode_badge_ + "] " + preedit));

    auto list = std::make_unique<fcitx::CommonCandidateList>();
    list->setLayoutHint(fcitx::CandidateLayoutHint::Horizontal);
    if (payload.contains("candidates") && payload["candidates"].is_array()) {
        for (const auto &cand : payload["candidates"]) {
            std::string text = cand.value("text", "");
            std::string comment = cand.is_object() && cand.contains("comment") &&
                                          cand["comment"].is_string()
                                      ? cand["comment"].get<std::string>()
                                      : "";
            if (!text.empty()) {
                list->append(std::make_unique<ZetaCandidateWord>(this, text, comment));
            }
        }
    }
    int selected = payload.value("selected_index", 0);
    if (list->size() > 0 && selected >= 0 && selected < list->size()) {
        list->setCursorIndex(selected);
    }
    panel.setCandidateList(std::move(list));

    ic->updatePreedit();
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

void ZetaEngine::scheduleAsyncPoll(fcitx::InputContext *ic,
                                   const std::string &session_id,
                                   uint64_t revision) {
    auto ic_ref = ic->watch();
    async_poll_timer_ = instance_->eventLoop().addTimeEvent(
        CLOCK_MONOTONIC, fcitx::now(CLOCK_MONOTONIC) + 150000, 0,
        [this, ic_ref, session_id, revision](fcitx::EventSourceTime *, uint64_t) {
            if (!ic_ref.isValid()) {
                return false;
            }
            nlohmann::json poll = {
                {"op", "poll_async"},
                {"session_id", session_id},
                {"revision", revision},
            };
            auto resp = client_.request(poll);
            if (resp && resp->value("op", "") == "async_update") {
                applyPreeditUpdate(ic_ref.get(), *resp);
            }
            return false;
        });
}

void ZetaEngine::keyEvent(const fcitx::InputMethodEntry &,
                          fcitx::KeyEvent &keyEvent) {
    if (keyEvent.isRelease()) {
        return;
    }

    auto *ic = keyEvent.inputContext();
    const auto key = keyEvent.key();
    const auto states = key.states();
    const std::string sid = sessionIdFor(ic);

    nlohmann::json req = {
        {"op", "key_event"},
        {"session_id", sid},
        {"keyval", static_cast<uint32_t>(key.sym())},
        {"modifiers",
         {
             {"shift", states.test(fcitx::KeyState::Shift)},
             {"ctrl", states.test(fcitx::KeyState::Ctrl)},
             {"alt", states.test(fcitx::KeyState::Alt)},
             {"super_key", states.test(fcitx::KeyState::Super)},
         }},
    };

    if (!ic->program().empty()) {
        req["app_class"] = ic->program();
    }
    if (auto sb = surroundingBeforeFor(ic)) {
        req["surrounding_before"] = *sb;
    }

    auto resp = client_.request(req);
    if (!resp || resp->value("op", "") != "action" || !resp->contains("action")) {
        // Daemon unreachable -> fail open (pass key through cleanly)
        return;
    }

    const auto &action = (*resp)["action"];
    const std::string kind = action.value("type", "pass_through");
    if (action.contains("mode_badge") && action["mode_badge"].is_string()) {
        last_mode_badge_ = action["mode_badge"].get<std::string>();
    }

    if (kind == "pass_through") {
        if (!ic->inputPanel().overlayMessage().empty()) {
            ic->inputPanel().setOverlayMessage(fcitx::Text());
            ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        }
        return;
    }

    if (kind == "update_preedit") {
        applyPreeditUpdate(ic, action);
        if (action.contains("llm_trigger") && !action["llm_trigger"].is_null()) {
            uint64_t rev = action.value("revision", uint64_t{0});
            scheduleAsyncPoll(ic, sid, rev);
        } else {
            async_poll_timer_.reset();
        }
        keyEvent.filterAndAccept();
        return;
    }

    if (kind == "commit") {
        async_poll_timer_.reset();
        clearPanel(ic);
        int del_chars = action.value("delete_before_chars", 0);
        if (del_chars > 0) {
            if (ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) {
                ic->deleteSurroundingText(-del_chars, static_cast<unsigned int>(del_chars));
            } else {
                // Fallback for Wayland clients without SurroundingText support
                fcitx::Key bs(FcitxKey_BackSpace);
                for (int i = 0; i < del_chars; ++i) {
                    ic->forwardKey(bs, false);
                    ic->forwardKey(bs, true);
                }
            }
        }
        std::string text = action.value("text", "");
        if (!text.empty()) {
            ic->commitString(text);
        }
        // Subtle non-blocking micro-hint after stream replacement or Undo&Flip (auto-clears on next key)
        if (action.contains("hint") && action["hint"].is_string()) {
            std::string hint = action["hint"].get<std::string>();
            if (!hint.empty()) {
                ic->inputPanel().setOverlayMessage(fcitx::Text(hint));
                ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
            }
        }
        keyEvent.filterAndAccept();
    }
}

} // namespace zeta

FCITX_ADDON_FACTORY(zeta::ZetaFactory);
