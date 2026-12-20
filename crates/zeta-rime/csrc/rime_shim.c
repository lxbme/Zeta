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
    traits.distribution_version = "0.2.1";
    traits.app_name = "rime.zeta";
    traits.min_log_level = 2; /* ERROR only to keep CLI/daemon stdout clean */

    api->setup(&traits);
    api->initialize(&traits);
    if (api->start_maintenance(False)) {
        api->join_maintenance_thread();
    }

    RimeSessionId session = api->create_session();
    if (!session) {
        api->finalize();
        return -3;
    }

    /* A session alone does not establish which schema is active. */
    char active[256] = {0};
    if (!schema_id || !*schema_id || strlen(schema_id) >= sizeof(active) ||
        !api->select_schema(session, schema_id) ||
        !api->get_current_schema(session, active, sizeof(active)) ||
        strcmp(active, schema_id) != 0) {
        zeta_rime_shutdown((uintptr_t)session);
        return -4;
    }
    /* Some librime versions also select arbitrary missing IDs. Verify the
       deployed schema itself before reporting a usable backend. */
    RimeConfig schema = {0};
    if (!api->schema_open(active, &schema)) {
        zeta_rime_shutdown((uintptr_t)session);
        return -4;
    }
    const char* declared = api->config_get_cstring(&schema, "schema/schema_id");
    Bool valid = declared && strcmp(declared, active) == 0;
    api->config_close(&schema);
    if (!valid) {
        zeta_rime_shutdown((uintptr_t)session);
        return -4;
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
    if (!ok) {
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

void zeta_rime_shutdown(uintptr_t session) {
    RimeApi* api = rime_get_api();
    if (!api) return;
    if (session) {
        api->destroy_session((RimeSessionId)session);
    }
    api->finalize();
}
