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
    uintptr_t* out_session
);

int zeta_rime_query(
    uintptr_t session,
    const char* raw_pinyin,
    size_t offset,
    int max_results,
    ZetaRimeCandidate* out_buf
);

void zeta_rime_free_candidates(ZetaRimeCandidate* buf, int count);

void zeta_rime_shutdown(uintptr_t session);

#ifdef __cplusplus
}
#endif

#endif
