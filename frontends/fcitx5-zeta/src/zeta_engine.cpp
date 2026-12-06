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
    bool is_password = ic->capabilityFlags().test(fcitx::CapabilityFlag::Password);
    nlohmann::json req = {
        {"op", "focus_in"},
        {"session_id", sessionIdFor(ic)},
        {"app_class", ic->program()},
        {"app_title", ""},
        {"is_password", is_password},
    };
    client_.request(req);
}

void ZetaEngine::reset(const fcitx::InputMethodEntry &,
                       fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    async_poll_timer_.reset();
    semantic_poll_timer_.reset();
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
    semantic_poll_timer_.reset();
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

void ZetaEngine::applyDeleteAndCommit(fcitx::InputContext *ic, int del_chars,
                                      const std::string &text) {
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
    if (!text.empty()) {
        ic->commitString(text);
    }
}

void ZetaEngine::applyCandidateBar(fcitx::InputContext *ic, const nlohmann::json &payload) {
    if (!payload.contains("candidates") || !payload["candidates"].is_array() ||
        payload["candidates"].empty()) {
        return;
    }
    auto &panel = ic->inputPanel();
    panel.reset();

    std::string header = "[" + last_mode_badge_ + "]";
    if (payload.contains("hint") && payload["hint"].is_string()) {
        std::string h = payload["hint"].get<std::string>();
        if (!h.empty()) {
            header += " " + h;
        }
    }
    panel.setAuxUp(fcitx::Text(header));

    auto list = std::make_unique<fcitx::CommonCandidateList>();
    list->setLayoutHint(fcitx::CandidateLayoutHint::Horizontal);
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
    int selected = payload.value("selected_index", 0);
    if (list->size() > 0 && selected >= 0 && selected < list->size()) {
        list->setCursorIndex(selected);
    }
    panel.setCandidateList(std::move(list));
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

void ZetaEngine::applyPreeditUpdate(fcitx::InputContext *ic, const nlohmann::json &payload) {
    std::string preedit = payload.value("preedit", "");
    bool has_cands = payload.contains("candidates") && payload["candidates"].is_array() &&
                     !payload["candidates"].empty();
    if (preedit.empty() && !has_cands) {
        clearPanel(ic);
        return;
    }

    last_mode_badge_ = payload.value("mode_badge", "Zeta");
    if (preedit.empty() && has_cands) {
        // Post-replace StreamReplace candidate picker: show candidate bar without touching preedit
        applyCandidateBar(ic, payload);
        return;
    }

    auto &panel = ic->inputPanel();
    panel.reset();

    fcitx::Text preedit_text(preedit);
    preedit_text.setCursor(static_cast<int>(preedit.size()));
    if (ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit)) {
        panel.setClientPreedit(preedit_text);
    } else {
        panel.setPreedit(preedit_text);
    }
    std::string aux = "[" + last_mode_badge_ + "] " + preedit;
    if (payload.contains("hint") && payload["hint"].is_string()) {
        std::string h = payload["hint"].get<std::string>();
        if (!h.empty()) {
            aux += "  " + h;
        }
    }
    panel.setAuxUp(fcitx::Text(aux));

    auto list = std::make_unique<fcitx::CommonCandidateList>();
    list->setLayoutHint(fcitx::CandidateLayoutHint::Horizontal);
    if (has_cands) {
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

void ZetaEngine::scheduleSemanticPoll(fcitx::InputContext *ic,
                                      const std::string &session_id,
                                      uint64_t revision,
                                      int remaining_ticks) {
    if (remaining_ticks <= 0) {
        semantic_poll_timer_.reset();
        return;
    }
    auto ic_ref = ic->watch();
    semantic_poll_timer_ = instance_->eventLoop().addTimeEvent(
        CLOCK_MONOTONIC, fcitx::now(CLOCK_MONOTONIC) + 300000, 0,
        [this, ic_ref, session_id, revision, remaining_ticks](fcitx::EventSourceTime *, uint64_t) {
            if (!ic_ref.isValid()) {
                return false;
            }
            auto *ctx = ic_ref.get();
            nlohmann::json poll = {
                {"op", "poll_async"},
                {"session_id", session_id},
                {"revision", revision},
            };
            auto resp = client_.request(poll);
            if (!resp) {
                return false;
            }
            std::string op = resp->value("op", "");
            if (op == "semantic_hint") {
                std::string hint = resp->value("hint", "");
                if (!hint.empty()) {
                    ctx->inputPanel().setOverlayMessage(fcitx::Text(hint));
                    ctx->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
                }
                return false;
            }
            if (op == "async_commit") {
                std::string expected_suffix = resp->value("expected_suffix", "");
                if (!expected_suffix.empty()) {
                    if (auto sb = surroundingBeforeFor(ctx)) {
                        if (sb->size() < expected_suffix.size() ||
                            sb->compare(sb->size() - expected_suffix.size(),
                                        expected_suffix.size(), expected_suffix) != 0) {
                            return false;
                        }
                    }
                }
                clearPanel(ctx);
                applyDeleteAndCommit(ctx, resp->value("delete_before_chars", 0),
                                     resp->value("text", ""));
                if (resp->contains("hint") && (*resp)["hint"].is_string()) {
                    std::string hint = (*resp)["hint"].get<std::string>();
                    if (!hint.empty()) {
                        ctx->inputPanel().setOverlayMessage(fcitx::Text(hint));
                        ctx->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
                    }
                }
                return false;
            }
            if (op == "no_update" && remaining_ticks > 1) {
                scheduleSemanticPoll(ctx, session_id, revision, remaining_ticks - 1);
            }
            return false;
        });
}

void ZetaEngine::keyEvent(const fcitx::InputMethodEntry &,
                          fcitx::KeyEvent &keyEvent) {
    if (keyEvent.isRelease()) {
        return;
    }
    // Never forward bare modifier keydowns (Alt_L, Shift_L, Ctrl_L, Super_L) or clear active popups/hints
    // when the user is holding Alt to press Alt+Return / Alt+Backspace!
    if (keyEvent.key().isModifier()) {
        return;
    }

    auto *ic = keyEvent.inputContext();
    const auto key = keyEvent.key();
    const auto states = key.states();
    const std::string sid = sessionIdFor(ic);
    const bool is_password = ic->capabilityFlags().test(fcitx::CapabilityFlag::Password);

    // Hardware-level privacy fast-path: never send surrounding text or buffer password fields!
    nlohmann::json req = {
        {"op", "key_event"},
        {"session_id", sid},
        {"keyval", static_cast<uint32_t>(key.sym())},
        {"is_password", is_password},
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
    if (!is_password) {
        if (auto sb = surroundingBeforeFor(ic)) {
            req["surrounding_before"] = *sb;
        }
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
        semantic_poll_timer_.reset();
        if (!ic->inputPanel().overlayMessage().empty() || ic->inputPanel().candidateList()) {
            clearPanel(ic);
        }
        if (action.contains("semantic_trigger") && action["semantic_trigger"].is_object()) {
            uint64_t rev = action["semantic_trigger"].value("revision", uint64_t{0});
            scheduleSemanticPoll(ic, sid, rev, 16);
        }
        return;
    }

    if (kind == "update_preedit") {
        semantic_poll_timer_.reset();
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
        semantic_poll_timer_.reset();
        clearPanel(ic);
        applyDeleteAndCommit(ic, action.value("delete_before_chars", 0),
                             action.value("text", ""));

        bool has_picker_cands = action.contains("candidates") && action["candidates"].is_array() &&
                                !action["candidates"].empty();
        if (has_picker_cands) {
            applyCandidateBar(ic, action);
        } else if (action.contains("hint") && action["hint"].is_string()) {
            std::string hint = action["hint"].get<std::string>();
            if (!hint.empty()) {
                ic->inputPanel().setOverlayMessage(fcitx::Text(hint));
                ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
            }
        }
        if (action.contains("semantic_trigger") && action["semantic_trigger"].is_object()) {
            uint64_t rev = action["semantic_trigger"].value("revision", uint64_t{0});
            scheduleSemanticPoll(ic, sid, rev, 16);
        }
        keyEvent.filterAndAccept();
    }
}

} // namespace zeta

FCITX_ADDON_FACTORY(zeta::ZetaFactory);
