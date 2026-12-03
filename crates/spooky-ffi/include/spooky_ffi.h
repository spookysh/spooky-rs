#ifndef SPOOKY_FFI_H
#define SPOOKY_FFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Owned UTF-8 result buffer returned by `spooky-ffi`.
 * Callers MUST release every returned `SpookyResult` exactly once with `spooky_result_free`.
 */
typedef struct SpookyResult {
    bool ok;
    uint8_t *data_ptr;
    size_t data_len;
    uint8_t *err_ptr;
    size_t err_len;
} SpookyResult;

void spooky_result_free(SpookyResult res);

SpookyResult spooky_core_version(void);

SpookyResult spooky_parse_lexical(const uint8_t *ptr, size_t len);

SpookyResult spooky_serialize_lexical(const uint8_t *ptr, size_t len);

SpookyResult spooky_lexical_to_markdown(const uint8_t *ptr, size_t len);

SpookyResult spooky_markdown_to_lexical(
    const uint8_t *md_ptr,
    size_t md_len,
    const uint8_t *cards_ptr,
    size_t cards_len
);

SpookyResult spooky_render_post_bundle(const uint8_t *input_ptr, size_t input_len);

SpookyResult spooky_render_lexical_html(
    const uint8_t *lexical_ptr,
    size_t lexical_len,
    const uint8_t *site_url_ptr,
    size_t site_url_len
);

SpookyResult spooky_extract_media_urls(const uint8_t *ptr, size_t len);

SpookyResult spooky_rewrite_document_urls(
    const uint8_t *doc_ptr,
    size_t doc_len,
    const uint8_t *from_ptr,
    size_t from_len,
    const uint8_t *to_ptr,
    size_t to_len
);

SpookyResult spooky_merge_lexical_documents(
    const uint8_t *base_ptr,
    size_t base_len,
    const uint8_t *local_ptr,
    size_t local_len,
    const uint8_t *remote_ptr,
    size_t remote_len
);

uint32_t spooky_reading_minutes(
    const uint8_t *html_ptr,
    size_t html_len,
    uint32_t additional_images
);

#ifdef __cplusplus
}
#endif

#endif /* SPOOKY_FFI_H */
