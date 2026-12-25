#include "rime_shim.h"

#include <rime_api.h>
#include <stdlib.h>
#include <string.h>

static char* dup_cstr(const char* s) {
    if (!s) return NULL;
    size_t len = strlen(s);
    char* out = (char*)malloc(len + 1);
    if (!out) return NULL;
    memcpy(out, s, len + 1);
    return out;
}

int zeta_rime_init(
    const char* shared_data_dir,
    const char* user_data_dir,
    const char* schema_id,
    const char* staging_dir,
    uintptr_t* out_session
) {
    if (!out_session) return -1;
    RimeApi* api = rime_get_api();
    if (!api) return -2;

    RIME_STRUCT(RimeTraits, traits);
    traits.shared_data_dir = shared_data_dir;
    traits.user_data_dir = user_data_dir;
    traits.distribution_name = "Zeta";
    traits.distribution_code_name = "zeta-ime";
    traits.distribution_version = "0.2.2";
    traits.app_name = "rime.zeta";
    traits.min_log_level = 2; /* ERROR only to keep CLI/daemon stdout clean */

    if (staging_dir) {
#if defined(ZETA_HAVE_RIME_CANDIDATE_PREVIEW)
        if (!RIME_API_AVAILABLE(api, get_candidate_preview) ||
            !RIME_API_AVAILABLE(api, free_candidate_preview) ||
            !RIME_API_AVAILABLE(api, highlight_candidate) ||
            !RIME_API_AVAILABLE(api, set_input)) return -4;
        traits.staging_dir = staging_dir;
#else
        return -4;
#endif
    }

    // Runtime::acquire serializes opens. Older librime versions initialize
    // glog in setup() and leave it active across finalize().
    static Bool setup_done = False;
    if (!setup_done) {
        api->setup(&traits);
        setup_done = True;
    }
    // Each new runtime still needs its own data and staging directories.
    api->initialize(&traits);
    // Use the deployed tables read-only. No maintenance or schema patching
    // may target the user's build directory from the private profile.
    if (staging_dir) {
        *out_session = zeta_rime_projection("initial");
        if (*out_session) return 0;
        api->finalize();
        return -5;
    }
    if (api->start_maintenance(False)) {
        api->join_maintenance_thread();
    }

    RimeSessionId session = api->create_session();
    if (!session) { api->finalize(); return -3; }

    if (schema_id && schema_id[0] != '\0') {
        char selected[256] = {0};
        if (!api->select_schema(session, schema_id) ||
            !api->get_current_schema(session, selected, sizeof(selected)) ||
            strcmp(selected, schema_id)) {
            api->destroy_session(session);
            api->finalize();
            return -6;
        }
    }
    /* Ensure Chinese mode (not ascii_mode) and simplified output */
    api->set_option(session, "ascii_mode", False);

    *out_session = (uintptr_t)session;
    return 0;
}

int zeta_rime_query(
    uintptr_t session,
    const char* raw_pinyin,
    int max_results,
    int allow_simulation,
    ZetaRimeCandidate* out_buf
) {
    if (!session || !raw_pinyin || !out_buf || max_results <= 0) {
        return 0;
    }
    RimeApi* api = rime_get_api();
    if (!api) return 0;

    api->clear_composition((RimeSessionId)session);

    Bool ok = False;
    if (RIME_API_AVAILABLE(api, set_input)) {
        ok = api->set_input((RimeSessionId)session, raw_pinyin);
    }
    // Simulated key sequences can commit, so projections only use set_input.
    if (!ok && allow_simulation) {
        ok = api->simulate_key_sequence((RimeSessionId)session, raw_pinyin);
    }
    if (!ok) {
        api->clear_composition((RimeSessionId)session);
        return 0;
    }

    int count = 0;
    if (RIME_API_AVAILABLE(api, candidate_list_begin) &&
        RIME_API_AVAILABLE(api, candidate_list_next) &&
        RIME_API_AVAILABLE(api, candidate_list_end)) {
        RimeCandidateListIterator iter;
        memset(&iter, 0, sizeof(iter));
        if (api->candidate_list_begin((RimeSessionId)session, &iter)) {
            while (count < max_results && api->candidate_list_next(&iter)) {
                if (iter.candidate.text && iter.candidate.text[0] != '\0') {
                    out_buf[count].text = dup_cstr(iter.candidate.text);
                    out_buf[count].comment = dup_cstr(iter.candidate.comment);
                    out_buf[count].remaining = NULL;
                    count++;
                }
            }
            api->candidate_list_end(&iter);
        }
    } else {
        RIME_STRUCT(RimeContext, ctx);
        if (api->get_context((RimeSessionId)session, &ctx)) {
            int n = ctx.menu.num_candidates;
            if (n > max_results) n = max_results;
            for (int i = 0; i < n; i++) {
                if (ctx.menu.candidates[i].text) {
                    out_buf[count].text = dup_cstr(ctx.menu.candidates[i].text);
                    out_buf[count].comment = dup_cstr(ctx.menu.candidates[i].comment);
                    out_buf[count].remaining = NULL;
                    count++;
                }
            }
            api->free_context(&ctx);
        }
    }

    /* Inspect each candidate's unconsumed raw pinyin suffix (`text_after_selection`)
     * so callers can distinguish full-input candidates from partial-prefix candidates
     * (e.g. `意见` + `chehui` inside `yijianchehui`) without mutating Rime's userdb. */
#if defined(ZETA_HAVE_RIME_HIGHLIGHT_CANDIDATE)
    if (count > 0 && RIME_API_AVAILABLE(api, highlight_candidate)) {
#if defined(ZETA_HAVE_RIME_CANDIDATE_PREVIEW)
        int use_preview_api =
            RIME_API_AVAILABLE(api, get_candidate_preview) &&
            RIME_API_AVAILABLE(api, free_candidate_preview);
#endif
        for (int i = 0; i < count; i++) {
            if (i > 0 && !api->highlight_candidate((RimeSessionId)session, (size_t)i)) {
                break;
            }
#if defined(ZETA_HAVE_RIME_CANDIDATE_PREVIEW)
            if (use_preview_api) {
                RIME_STRUCT(RimeCandidatePreview, pv);
                if (api->get_candidate_preview((RimeSessionId)session, &pv)) {
                    if (pv.text_after_selection && pv.text_after_selection[0] != '\0') {
                        out_buf[i].remaining = dup_cstr(pv.text_after_selection);
                    }
                    api->free_candidate_preview(&pv);
                }
                continue;
            }
#endif
            /* Fallback for librime < 1.18 (headers without RimeCandidatePreview):
             * after highlighting candidate `i` on a freshly set composition,
             * `ctx.commit_text_preview` equals `candidate.text` followed by the
             * unconsumed raw pinyin suffix, and `ctx.composition.preedit + sel_end`
             * likewise points to the unconsumed suffix. */
            RIME_STRUCT(RimeContext, ctx);
            if (api->get_context((RimeSessionId)session, &ctx)) {
                const char* rem = NULL;
                if (ctx.commit_text_preview && out_buf[i].text) {
                    size_t text_len = strlen(out_buf[i].text);
                    if (strncmp(ctx.commit_text_preview, out_buf[i].text, text_len) == 0 &&
                        ctx.commit_text_preview[text_len] != '\0') {
                        rem = ctx.commit_text_preview + text_len;
                    }
                }
                if (!rem &&
                    ctx.composition.preedit &&
                    ctx.composition.sel_end >= 0 &&
                    ctx.composition.sel_end < ctx.composition.length) {
                    size_t preedit_len = strlen(ctx.composition.preedit);
                    size_t sel_end = (size_t)ctx.composition.sel_end;
                    if (sel_end < preedit_len && ctx.composition.preedit[sel_end] != '\0') {
                        rem = ctx.composition.preedit + sel_end;
                    }
                }
                if (rem) {
                    out_buf[i].remaining = dup_cstr(rem);
                }
                api->free_context(&ctx);
            }
        }
    }
#endif

    api->clear_composition((RimeSessionId)session);
    return count;
}

void zeta_rime_free_candidates(ZetaRimeCandidate* buf, int count) {
    if (!buf) return;
    for (int i = 0; i < count; i++) {
        free(buf[i].text);
        free(buf[i].comment);
        free(buf[i].remaining);
        buf[i].text = NULL;
        buf[i].comment = NULL;
        buf[i].remaining = NULL;
    }
}

int zeta_rime_wanxiang_configured(void) {
    RimeApi* api = rime_get_api();
    RimeConfig cfg = {0};
    if (!api->find_module("grammar") || !api->schema_open("rime_ice", &cfg)) return 0;
    char language[128] = {0};
    Bool contextual = False;
    int configured = api->config_get_string(&cfg, "grammar/language", language, sizeof(language)) &&
                     !strcmp(language, "wanxiang-lts-zh-hans") &&
                     api->config_get_bool(&cfg, "translator/contextual_suggestions", &contextual) &&
                     contextual;
    api->config_close(&cfg);
    return configured;
}

void zeta_rime_shutdown(uintptr_t session) {
    RimeApi* api = rime_get_api();
    if (!api) return;
    if (session) {
        api->destroy_session((RimeSessionId)session);
    }
    api->finalize();
}

void zeta_rime_destroy(uintptr_t session) {
    if (session) rime_get_api()->destroy_session(session);
}

// The schema cache is shared within librime. Keep this in-memory config
// alive through session creation so the translator opens the new dictionary.
// Existing sessions retain their own translator until a successful swap.
uintptr_t zeta_rime_projection(const char* name) {
    RimeApi* api = rime_get_api();
    RimeConfig cfg = {0};
    if (!api->schema_open("rime_ice", &cfg)) return 0;
    RimeSessionId s = 0;
    const char* dictionary = api->config_get_cstring(&cfg, "translator/dictionary");
    Bool enabled = True;
    api->config_get_bool(&cfg, "translator/enable_user_dict", &enabled);
    if (enabled && dictionary && !strcmp(dictionary, "rime_ice") &&
        api->config_set_string(&cfg, "translator/user_dict", name)) {
        s = api->create_session();
        char active[64] = {0};
        if (s && (!api->select_schema(s, "rime_ice") ||
                  !api->get_current_schema(s, active, sizeof(active)) ||
                  strcmp(active, "rime_ice"))) {
            api->destroy_session(s);
            s = 0;
        }
        if (s) {
            api->set_option(s, "ascii_mode", False);
            api->set_option(s, "emoji", False);
        }
    }
    api->config_close(&cfg);
    return s;
}

#if defined(ZETA_HAVE_RIME_CANDIDATE_PREVIEW)
static int pick_character(RimeApi* api, RimeSessionId s, const char* prefix,
                          size_t bytes, const char* ch, const char* tail) {
    RimeCandidateListIterator it = {0};
    if (!api->candidate_list_begin(s, &it)) return 0;
    size_t i = 0;
    int found = 0;
    while (i < 1024 && api->candidate_list_next(&it)) {
        if (it.candidate.text && !strcmp(it.candidate.text, ch)) {
            found = 1;
            break;
        }
        ++i;
    }
    api->candidate_list_end(&it);
    if (!found || (i > 0 && !api->highlight_candidate(s, i))) return 0;

    // A displayed character can consume a different spelling. Verify both
    // boundaries before selection, which may itself commit the final pick.
    RIME_STRUCT(RimeCandidatePreview, p);
    if (!api->get_candidate_preview(s, &p)) return 0;
    const char* before = p.text_before_selection ? p.text_before_selection : "";
    const char* after = p.text_after_selection ? p.text_after_selection : "";
    int matches = strlen(before) == bytes && !memcmp(before, prefix, bytes) &&
                  p.selected_text && !strcmp(p.selected_text, ch) && !strcmp(after, tail);
    api->free_candidate_preview(&p);
    return matches && api->select_candidate(s, i);
}
#endif

int zeta_rime_learn(const char* name, const char* reading, const char* text,
                    const char* const* characters, size_t count) {
#if defined(ZETA_HAVE_RIME_CANDIDATE_PREVIEW)
    RimeApi* api = rime_get_api();
    // Do not carry the training commit's sentence context into previews,
    // other applications, or the next word being replayed.
    RimeSessionId s = zeta_rime_projection(name);
    if (!s) return 0;
    int success = 0;
    if (!api->set_input(s, reading)) goto done;
    const char* rest = reading;
    size_t bytes = 0;
    for (size_t i = 0; i < count; ++i) {
        const char* sep = strchr(rest, '\'');
        if ((sep != NULL) != (i + 1 < count)) goto done;
        rest = sep ? sep + 1 : "";
        if (!pick_character(api, s, text, bytes, characters[i], rest)) goto done;
        bytes += strlen(characters[i]);
    }
    RIME_STRUCT(RimeCommit, commit);
    if (!api->get_commit(s, &commit)) {
        if (!api->commit_composition(s) || !api->get_commit(s, &commit)) goto done;
    }
    success = commit.text && !strcmp(commit.text, text);
    api->free_commit(&commit);
done:
    api->clear_composition(s);
    api->destroy_session(s);
    return success;
#else
    return 0;
#endif
}
