#ifndef FERROUS_REMOTE_DISPATCH_H
#define FERROUS_REMOTE_DISPATCH_H

#pragma once

#include <stdarg.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

// `major << 16 | minor`.
#define FERROUS_DISPATCH_ABI_VERSION 65536

#define FERROUS_DISPATCH_E_INTERNAL -3

#define FERROUS_DISPATCH_E_INVALID -1

#define FERROUS_DISPATCH_E_PANIC -2

// The host callback writes at most this many bytes (including the NUL).
#define FERROUS_DISPATCH_HOST_BUFFER (64 * 1024)

#define FERROUS_DISPATCH_OK 0

// Opaque change tracker handle.
typedef struct FerrousRemoteTracker FerrousRemoteTracker;

// The callback and its opaque user pointer.
typedef struct {
    int32_t (*call)(void *user,
                    const char *op,
                    const char *args_json,
                    char *result_json,
                    uint32_t result_capacity);
    void *user;
} FerrousRemoteHostCall;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

// The crate's ABI version (`0x00010000`). Refuse to run on a mismatch.
uint32_t ferrous_remote_dispatch_ffi_abi_version(void);

// A static version string. Do not free it.
const char *ferrous_remote_dispatch_ffi_version_string(void);

// Answers one `RemoteCall`.
//
// `request_json` is `{ "requestType": "...", "requestData": ... }` exactly as
// `ferrous_remote_poll_call` returned it. `out_reply` receives
// `{ "ok": true, "data": ... }` or `{ "ok": false, "code": 205, "comment": "..." }`, ready for
// `ferrous_remote_reply`. Free it with [`ferrous_remote_dispatch_string_free`].
//
// # Safety
// `request_json` must be a NUL-terminated UTF-8 string, `call` must point to a live
// [`FerrousRemoteHostCall`], and `out_reply` must be writable for one `char*`.
int32_t ferrous_remote_dispatch_json(const char *request_json,
                                     const FerrousRemoteHostCall *call,
                                     char **out_reply);

// The calling thread's last failure message, valid until the next call on that thread.
// Returns NULL when nothing has failed there.
const char *ferrous_remote_dispatch_last_error(void);

// Frees a string this library returned. `NULL` is ignored.
//
// # Safety
// `text` must come from this library and not be freed twice.
void ferrous_remote_dispatch_string_free(char *text);

// Frees a tracker. `NULL` is ignored.
//
// # Safety
// `tracker` must come from [`ferrous_remote_tracker_new`] and not be used afterwards.
void ferrous_remote_tracker_free(FerrousRemoteTracker *tracker);

// Creates a change tracker. It holds the last observed state, so the shell can call
// `ferrous_remote_tracker_poll` once per UI tick and emit what changed.
FerrousRemoteTracker *ferrous_remote_tracker_new(void);

// Polls the host for state changes.
//
// Writes `{ "events": [ { "eventType", "eventIntent", "eventData" } ] }`; `eventIntent` is the
// obs-websocket subscription bit. The first poll after creation (or after reset) returns an empty
// list: there is no baseline yet. Free the string with [`ferrous_remote_dispatch_string_free`].
//
// # Safety
// `tracker` must come from [`ferrous_remote_tracker_new`], `call` must point to a live
// [`FerrousRemoteHostCall`], and `out_events` must be writable for one `char*`.
int32_t ferrous_remote_tracker_poll(FerrousRemoteTracker *tracker,
                                    const FerrousRemoteHostCall *call,
                                    char **out_events);

// Forgets the last observed state; the next poll emits nothing. Call when the server restarts.
//
// # Safety
// `tracker` must come from [`ferrous_remote_tracker_new`] and not be freed.
void ferrous_remote_tracker_reset(FerrousRemoteTracker *tracker);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* FERROUS_REMOTE_DISPATCH_H */
