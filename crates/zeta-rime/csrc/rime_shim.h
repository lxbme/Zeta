#ifndef ZETA_RIME_SHIM_H
#define ZETA_RIME_SHIM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    char* text;
    char* comment;
    char* remaining;
} ZetaRimeCandidate;

int zeta_rime_init(
    const char* shared_data_dir,
    const char* user_data_dir,
    const char* schema_id,
    const char* staging_dir,
    uintptr_t* out_session
);

int zeta_rime_query(
    uintptr_t session,
    const char* raw_pinyin,
    int max_results,
    int allow_simulation,
    ZetaRimeCandidate* out_buf
);

void zeta_rime_free_candidates(ZetaRimeCandidate* buf, int count);

uintptr_t zeta_rime_projection(const char* name);
void zeta_rime_destroy(uintptr_t session);
int zeta_rime_learn(const char* name, const char* reading, const char* text,
                    const char* const* characters, size_t count);

int zeta_rime_wanxiang_configured(void);
void zeta_rime_shutdown(uintptr_t session);

#ifdef __cplusplus
}
#endif

#endif
