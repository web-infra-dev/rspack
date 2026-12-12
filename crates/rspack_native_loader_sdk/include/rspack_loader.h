#ifndef RSPACK_LOADER_H
#define RSPACK_LOADER_H
#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#ifdef __cplusplus
extern "C" {
#endif
#define RSPACK_LOADER_ABI 1u
typedef struct { const uint8_t *ptr; size_t len; } RspackBytes;
typedef struct { uint32_t version; size_t size; } RspackHeader;
typedef struct {
  RspackHeader header;
  /* The host copies both buffers synchronously. Empty map means absent. */
  void (*output)(void *call, RspackBytes code, RspackBytes map);
  /* severity 0 = warning, 1 = error. Offsets are UTF-8 bytes, end exclusive.
     Use SIZE_MAX for both offsets when no source span applies. */
  void (*diagnostic)(void *call, uint32_t severity, RspackBytes message, size_t start, size_t end);
} RspackHost;
typedef struct {
  RspackBytes filename, source;
  uint32_t mode; /* 0 none, 1 development, 2 production */
  uint32_t source_map; /* 0 disabled, 1 lines, 2 columns */
} RspackInput;
typedef struct {
  RspackHeader header;
  /* Check the host header before using its callbacks. NULL signals failure. */
  void *(*init)(const RspackHost *host, RspackBytes options, void *call);
  /* Concurrent on one instance. All pointers except host and state are call-scoped.
     On success call output exactly once. No callbacks after returning. */
  bool (*transform)(const void *state, const RspackInput *input, void *call);
  void (*deinit)(void *state);
} RspackLoader;
#ifdef _WIN32
__declspec(dllexport)
#endif
const RspackLoader *rspack_loader_v1(void);
#ifdef __cplusplus
}
#endif
#endif
