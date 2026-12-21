#ifndef CYBERHAND_COMPUTER_USE_H
#define CYBERHAND_COMPUTER_USE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CH_ABI_VERSION 1u
#define CH_OK 0
#define CH_STOPPED 1
#define CH_CANCELLED 2
#define CH_ERROR (-1)
#define CH_PANIC (-2)

typedef struct ch_computer ch_computer;
typedef struct ch_capture ch_capture;
typedef struct ch_signal ch_signal;
typedef struct ch_result ch_result;

/* A borrowed byte range, with no trailing NUL. Empty ranges are NULL/0. */
typedef struct {
    const uint8_t *data;
    size_t len;
} ch_bytes;

/* Top-down, tightly packed B, G, R, unused alpha. Signed desktop origin. */
typedef struct {
    ch_bytes pixels;
    size_t stride;
    uint32_t width, height;
    int32_t x, y;
} ch_frame;

/*
 * ABI v1, C calling convention. Check the major before creating handles.
 * The library owns all handles. Never copy, cast, or free them yourself.
 * All input pointers must remain readable for the duration of the call.
 * Output slots must be writable and separate from all inputs.
 */
uint32_t ch_abi_version(void);

/*
 * home is an absolute UTF-8 state directory. Both open functions set
 * *out to NULL on failure. All returned results must be released, even
 * on error. Use each controller and capture on its creator thread only,
 * one call at a time. Independent threads may own independent handles.
 */
ch_result *ch_open(uint32_t abi, const uint8_t *home, size_t length, ch_computer **out);
int32_t ch_close(ch_computer *computer);

/*
 * request is UTF-8 JSON, at most 1 MiB, e.g. {"action":{"kind":"pointer"}}.
 * signal may be NULL. Calls block until input cleanup has been attempted.
 * CH_STOPPED means the user stopped input. Discard outstanding actions.
 * CH_CANCELLED means the host cancelled. Either can follow partial input.
 */
ch_result *ch_execute(ch_computer *computer, const uint8_t *request, size_t length,
                      const ch_signal *signal);

/* Results are immutable, independent of the controller, and may change
 * threads. JSON and optional JPEG bytes expire at ch_result_free. */
int32_t ch_result_status(const ch_result *result);
ch_bytes ch_result_json(const ch_result *result);
ch_bytes ch_result_jpeg(const ch_result *result);
int32_t ch_result_free(ch_result *result);

/*
 * Pass NULL/0 for the primary display, or JSON with optional display
 * and region. Raw region coordinates are always absolute desktop pixels.
 * The open result describes the stream. A frame is borrowed until the next
 * call, even a failed call, or until close. Copy it for longer retention.
 * Reopen after a display change. No per-frame result handle is allocated.
 */
ch_result *ch_capture_open(uint32_t abi, const uint8_t *selection, size_t length,
                           ch_capture **out);
int32_t ch_capture_next(ch_capture *capture, ch_frame *out);
int32_t ch_capture_close(ch_capture *capture);

/*
 * A signal is shared across threads. ch_cancel is idempotent, wakes
 * pending waits and prevents subsequent actions using that signal.
 * Wait for every user to return before freeing. Use a fresh signal for
 * fresh work. No allocation is shared across C runtime boundaries.
 */
ch_signal *ch_cancel_new(void);
int32_t ch_cancel(const ch_signal *signal);
int32_t ch_cancel_free(ch_signal *signal);

/* Destructors accept NULL. CH_ERROR on the wrong thread leaves a handle
 * live. On CH_PANIC stop using the affected handle. Never retry a destructor
 * after CH_PANIC. Do not unload while any handle or call is active. */
#ifdef __cplusplus
}
#endif
#endif
