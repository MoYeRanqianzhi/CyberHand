/* Run with a writable, absolute UTF-8 state directory. Only pixels from
 * the primary display are read. No camera, files or agent are required. */
#include "cyberhand.h"
#include <stdio.h>
#include <string.h>

static int check(ch_result *result, int expected) {
    int status = ch_result_status(result);
    if (status == expected) return 1;
    ch_bytes json = ch_result_json(result);
    if (json.len) fwrite(json.data, 1, json.len, stderr);
    fputc('\n', stderr);
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2 || ch_abi_version() != CH_ABI_VERSION) return 2;
    const uint8_t *home = (const uint8_t *)argv[1];
    const uint8_t request[] = "{\"action\":{\"kind\":\"screenshot\"},"
                              "\"options\":{\"no_cursor\":true}}";
    ch_computer *pc = NULL;
    ch_capture *capture = NULL;
    ch_signal *cancel = NULL;
    ch_result *result = ch_open(CH_ABI_VERSION, home, strlen(argv[1]), &pc);
    int rc = 1;
    if (!check(result, CH_OK)) goto cleanup;
    ch_result_free(result);

    result = ch_execute(pc, request, sizeof request - 1, NULL);
    if (!check(result, CH_OK)) goto cleanup;
    ch_bytes jpeg = ch_result_jpeg(result);
    if (jpeg.len < 4 || jpeg.data[0] != 0xff || jpeg.data[1] != 0xd8) goto cleanup;
    printf("JPEG %zu bytes\n", jpeg.len);
    ch_result_free(result);

    result = ch_capture_open(CH_ABI_VERSION, NULL, 0, &capture);
    if (!check(result, CH_OK)) goto cleanup;
    for (int i = 0; i < 2; ++i) {
        ch_frame frame;
        if (ch_capture_next(capture, &frame) != CH_OK || !frame.pixels.data ||
            frame.stride != 4u * frame.width || frame.pixels.len != frame.stride * frame.height)
            goto cleanup;
        printf("BGRA %ux%u at %d,%d\n", frame.width, frame.height, frame.x, frame.y);
    }
    ch_result_free(result);
    result = NULL;

    cancel = ch_cancel_new();
    if (!cancel || ch_cancel(cancel) != CH_OK) goto cleanup;
    result = ch_execute(pc, request, sizeof request - 1, cancel);
    if (!check(result, CH_CANCELLED) || ch_result_jpeg(result).len) goto cleanup;
    rc = 0;
cleanup:
    if (ch_result_free(result) != CH_OK) rc = 1;
    if (ch_cancel_free(cancel) != CH_OK) rc = 1;
    if (ch_capture_close(capture) != CH_OK) rc = 1;
    if (ch_close(pc) != CH_OK) rc = 1;
    return rc;
}
