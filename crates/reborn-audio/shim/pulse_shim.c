/*
 * Y2Reborn PulseAudio-to-Y2/ALSA compatibility shim (libpulse.so.0)
 *
 * Implements the PulseAudio client ABI surface used by Soloist (dlopen'd
 * libpulse.so.0) on Y2Linux without requiring a PulseAudio or PipeWire daemon.
 *
 * Two output modes:
 *   1. Integrated Y2Reborn mode (Y2_PULSE_SOCKET=<unix_socket_path>):
 *      Streams framed S16_LE PCM and control events (OPEN, PCM, FLUSH, CORK,
 *      VOLUME, CLOSE) directly into Y2Reborn's single-owner SinkWorker so
 *      wired CS43131, internal speaker, Bluetooth A2DP, DAC volume, meter,
 *      and exclusive ALSA ownership all work seamlessly.
 *   2. Standalone ALSA mode (when Y2_PULSE_SOCKET is unset):
 *      dlopen's libasound.so.2 directly and plays S16_LE 44100 Hz stereo to
 *      Y2_PULSE_ALSA_DEVICE (default: "default").
 */

#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

/* ------------------------- PulseAudio ABI Types ------------------------- */

#define PA_CHANNELS_MAX 32U
#define PA_VOLUME_NORM ((uint32_t)0x10000U)
#define PA_INVALID_INDEX ((uint32_t)-1)

typedef uint64_t pa_usec_t;
typedef uint32_t pa_volume_t;

typedef enum pa_sample_format {
    PA_SAMPLE_U8 = 0,
    PA_SAMPLE_ALAW = 1,
    PA_SAMPLE_ULAW = 2,
    PA_SAMPLE_S16LE = 3,
    PA_SAMPLE_S16BE = 4,
    PA_SAMPLE_FLOAT32LE = 5,
    PA_SAMPLE_FLOAT32BE = 6,
    PA_SAMPLE_S32LE = 7,
    PA_SAMPLE_S32BE = 8,
    PA_SAMPLE_S24LE = 9,
    PA_SAMPLE_S24BE = 10,
    PA_SAMPLE_S24_32LE = 11,
    PA_SAMPLE_S24_32BE = 12,
    PA_SAMPLE_MAX = 13,
    PA_SAMPLE_INVALID = -1
} pa_sample_format_t;

typedef struct pa_sample_spec {
    pa_sample_format_t format;
    uint32_t rate;
    uint8_t channels;
} pa_sample_spec;

typedef struct pa_channel_map {
    uint8_t channels;
    int map[PA_CHANNELS_MAX];
} pa_channel_map;

typedef struct pa_cvolume {
    uint8_t channels;
    pa_volume_t values[PA_CHANNELS_MAX];
} pa_cvolume;

typedef struct pa_buffer_attr {
    uint32_t maxlength;
    uint32_t tlength;
    uint32_t prebuf;
    uint32_t minreq;
    uint32_t fragsize;
} pa_buffer_attr;

typedef struct pa_timing_info {
    struct timeval timestamp;
    int synchronized_clocks;
    pa_usec_t sink_usec;
    pa_usec_t source_usec;
    pa_usec_t transport_usec;
    int playing;
    int write_index_corrupt;
    int64_t write_index;
    int read_index_corrupt;
    int64_t read_index;
    pa_usec_t configured_sink_usec;
    pa_usec_t configured_source_usec;
    int64_t since_underrun;
} pa_timing_info;

typedef enum pa_context_state {
    PA_CONTEXT_UNCONNECTED = 0,
    PA_CONTEXT_CONNECTING = 1,
    PA_CONTEXT_AUTHORIZING = 2,
    PA_CONTEXT_SETTING_NAME = 3,
    PA_CONTEXT_READY = 4,
    PA_CONTEXT_FAILED = 5,
    PA_CONTEXT_TERMINATED = 6
} pa_context_state_t;

typedef enum pa_stream_state {
    PA_STREAM_UNCONNECTED = 0,
    PA_STREAM_CREATING = 1,
    PA_STREAM_READY = 2,
    PA_STREAM_FAILED = 3,
    PA_STREAM_TERMINATED = 4
} pa_stream_state_t;

typedef enum pa_operation_state {
    PA_OPERATION_RUNNING = 0,
    PA_OPERATION_DONE = 1,
    PA_OPERATION_CANCELLED = 2
} pa_operation_state_t;

typedef enum pa_seek_mode {
    PA_SEEK_RELATIVE = 0,
    PA_SEEK_ABSOLUTE = 1,
    PA_SEEK_RELATIVE_ON_READ = 2,
    PA_SEEK_RELATIVE_END = 3
} pa_seek_mode_t;

typedef struct pa_proplist {
    int dummy;
} pa_proplist;

typedef struct pa_sink_input_info {
    uint32_t index;
    const char *name;
    uint32_t owner_module;
    uint32_t client;
    uint32_t sink;
    pa_sample_spec sample_spec;
    pa_channel_map channel_map;
    pa_cvolume volume;
    pa_usec_t buffer_usec;
    pa_usec_t sink_usec;
    const char *resample_method;
    const char *driver;
    int mute;
    pa_proplist *proplist;
    int corked;
    int has_volume;
    int volume_writable;
    void *format;
} pa_sink_input_info;

typedef struct pa_mainloop_api {
    void *userdata;
} pa_mainloop_api;

typedef struct pa_threaded_mainloop pa_threaded_mainloop;
typedef struct pa_context pa_context;
typedef struct pa_stream pa_stream;
typedef struct pa_operation pa_operation;

typedef void (*pa_context_notify_cb_t)(pa_context *c, void *userdata);
typedef void (*pa_context_success_cb_t)(pa_context *c, int success, void *userdata);
typedef void (*pa_context_subscribe_cb_t)(pa_context *c, int t, uint32_t idx, void *userdata);
typedef void (*pa_sink_input_info_cb_t)(pa_context *c, const pa_sink_input_info *i, int eol, void *userdata);
typedef void (*pa_stream_notify_cb_t)(pa_stream *p, void *userdata);
typedef void (*pa_stream_success_cb_t)(pa_stream *p, int success, void *userdata);
typedef void (*pa_free_cb_t)(void *p);

/* ------------------------- Y2 Socket Wire Protocol ------------------------- */

#define Y2_MAGIC 0x59U
#define Y2_CMD_OPEN 1U
#define Y2_CMD_PCM 2U
#define Y2_CMD_FLUSH 3U
#define Y2_CMD_CORK 4U
#define Y2_CMD_VOLUME 5U
#define Y2_CMD_CLOSE 6U

typedef struct __attribute__((packed)) y2_hdr {
    uint8_t magic;
    uint8_t cmd;
    uint16_t flags;
    uint32_t len;
} y2_hdr_t;

typedef struct __attribute__((packed)) y2_open_payload {
    uint32_t rate;
    uint16_t channels;
    uint16_t format; /* 1 = S16LE */
} y2_open_payload_t;

typedef struct __attribute__((packed)) y2_timing_reply {
    uint64_t sink_usec;
    uint64_t played_bytes;
} y2_timing_reply_t;

/* ------------------------- Dynamic ALSA Loader ------------------------- */

typedef struct snd_pcm snd_pcm_t;
typedef unsigned long snd_pcm_uframes_t;
typedef long snd_pcm_sframes_t;

typedef struct alsa_api {
    void *handle;
    int (*open)(snd_pcm_t **pcm, const char *name, int stream, int mode);
    int (*close)(snd_pcm_t *pcm);
    int (*set_params)(snd_pcm_t *pcm, int format, int access, unsigned int channels,
                      unsigned int rate, int soft_resample, unsigned int latency);
    snd_pcm_sframes_t (*writei)(snd_pcm_t *pcm, const void *buffer, snd_pcm_uframes_t size);
    int (*prepare)(snd_pcm_t *pcm);
    int (*drop)(snd_pcm_t *pcm);
    int (*delay)(snd_pcm_t *pcm, snd_pcm_sframes_t *delayp);
    snd_pcm_sframes_t (*avail_update)(snd_pcm_t *pcm);
} alsa_api_t;

static alsa_api_t g_alsa;
static pthread_once_t g_alsa_once = PTHREAD_ONCE_INIT;

static void init_alsa_api(void) {
    g_alsa.handle = dlopen("libasound.so.2", RTLD_LAZY | RTLD_LOCAL);
    if (!g_alsa.handle) {
        return;
    }
    g_alsa.open = dlsym(g_alsa.handle, "snd_pcm_open");
    g_alsa.close = dlsym(g_alsa.handle, "snd_pcm_close");
    g_alsa.set_params = dlsym(g_alsa.handle, "snd_pcm_set_params");
    g_alsa.writei = dlsym(g_alsa.handle, "snd_pcm_writei");
    g_alsa.prepare = dlsym(g_alsa.handle, "snd_pcm_prepare");
    g_alsa.drop = dlsym(g_alsa.handle, "snd_pcm_drop");
    g_alsa.delay = dlsym(g_alsa.handle, "snd_pcm_delay");
    g_alsa.avail_update = dlsym(g_alsa.handle, "snd_pcm_avail_update");
}

/* ------------------------- Diagnostics ------------------------- */

static int g_debug = -1;

static uint64_t monotonic_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)ts.tv_nsec / 1000000ULL;
}

static void shim_log(const char *fmt, ...) {
    if (g_debug < 0) {
        const char *env = getenv("Y2_PULSE_DEBUG");
        g_debug = (env && env[0] == '1') ? 1 : 0;
    }
    if (!g_debug) {
        return;
    }
    va_list ap;
    fprintf(stderr, "[pulse-shim %llu] ", (unsigned long long)monotonic_ms());
    va_start(ap, fmt);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
    fputc('\n', stderr);
}

/* ------------------------- Internal Structs ------------------------- */

struct pa_threaded_mainloop {
    pthread_mutex_t lock;
    pthread_cond_t cond;
    pa_mainloop_api api;
    int running;
};

struct pa_operation {
    int refcount;
    pa_operation_state_t state;
};

struct pa_context {
    int refcount;
    pa_threaded_mainloop *ml;
    pa_context_state_t state;
    int last_errno;
    pa_context_notify_cb_t state_cb;
    void *state_ud;
    pa_context_subscribe_cb_t sub_cb;
    void *sub_ud;
    pa_stream *active_stream;
};

struct pa_stream {
    int refcount;
    pa_context *ctx;
    char name[128];
    uint32_t index;
    pa_sample_spec spec;
    pa_channel_map cmap;
    pa_cvolume volume;
    pa_stream_state_t state;
    int corked;
    int started;
    pa_timing_info timing;
    pa_stream_notify_cb_t state_cb;
    void *state_ud;
    pa_stream_notify_cb_t started_cb;
    void *started_ud;
    pa_stream_notify_cb_t underflow_cb;
    void *underflow_ud;

    /* Output backend state */
    int sock_fd;          /* >= 0 in Y2 socket mode */
    snd_pcm_t *alsa_pcm;  /* non-NULL in standalone ALSA mode */
    uint64_t bytes_written;
    uint64_t bytes_played_reported;
    uint64_t socket_bytes_sent;
    y2_timing_reply_t partial_reply;
    size_t reply_used;
    uint64_t sink_usec_reported;
    uint64_t start_mono_ms;
    int16_t *conv_buf;
    size_t conv_cap;
    /* Corked prebuffer queue (S16LE bytes buffered while corked == 1) */
    uint8_t *prebuf;
    size_t prebuf_len;
    size_t prebuf_cap;
    uint64_t prebuf_orig_bytes;
};

/* ------------------------- Helpers ------------------------- */

static size_t sample_size(pa_sample_format_t fmt) {
    switch (fmt) {
        case PA_SAMPLE_U8:
        case PA_SAMPLE_ALAW:
        case PA_SAMPLE_ULAW:
            return 1;
        case PA_SAMPLE_S16LE:
        case PA_SAMPLE_S16BE:
            return 2;
        case PA_SAMPLE_S24LE:
        case PA_SAMPLE_S24BE:
            return 3;
        case PA_SAMPLE_FLOAT32LE:
        case PA_SAMPLE_FLOAT32BE:
        case PA_SAMPLE_S32LE:
        case PA_SAMPLE_S32BE:
        case PA_SAMPLE_S24_32LE:
        case PA_SAMPLE_S24_32BE:
            return 4;
        default:
            return 2;
    }
}

static size_t frame_size(const pa_sample_spec *ss) {
    if (!ss || ss->channels == 0) {
        return 4;
    }
    return sample_size(ss->format) * ss->channels;
}

static int write_all(int fd, const void *buf, size_t len) {
    const uint8_t *p = (const uint8_t *)buf;
    while (len > 0) {
        ssize_t n = send(fd, p, len, MSG_NOSIGNAL);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        if (n == 0) {
            return -1;
        }
        p += n;
        len -= (size_t)n;
    }
    return 0;
}

static int y2_send_frame(int fd, uint8_t cmd, const void *payload, uint32_t len) {
    if (fd < 0) {
        return -1;
    }
    y2_hdr_t hdr;
    hdr.magic = Y2_MAGIC;
    hdr.cmd = cmd;
    hdr.flags = 0;
    hdr.len = len;
    if (write_all(fd, &hdr, sizeof(hdr)) < 0) {
        return -1;
    }
    if (len > 0 && payload) {
        if (write_all(fd, payload, len) < 0) {
            return -1;
        }
    }
    return 0;
}

static void y2_poll_timing(pa_stream *s) {
    if (s->sock_fd < 0) {
        return;
    }
    for (;;) {
        uint8_t *dst = (uint8_t *)&s->partial_reply;
        ssize_t n = recv(s->sock_fd, dst + s->reply_used,
                         sizeof(s->partial_reply) - s->reply_used, MSG_DONTWAIT);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) break;
        s->reply_used += (size_t)n;
        if (s->reply_used == sizeof(s->partial_reply)) {
            s->sink_usec_reported = s->partial_reply.sink_usec;
            s->bytes_played_reported = s->partial_reply.played_bytes;
            s->reply_used = 0;
        }
    }
}

static int y2_connect_socket(const char *path) {
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0) {
        return -1;
    }
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    if (strlen(path) >= sizeof(addr.sun_path)) {
        close(fd);
        return -1;
    }
    strncpy(addr.sun_path, path, sizeof(addr.sun_path) - 1);
    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
        shim_log("socket connect(%s) failed: %s", path, strerror(errno));
        close(fd);
        return -1;
    }
    return fd;
}

static pa_operation *op_done_new(void) {
    pa_operation *op = (pa_operation *)calloc(1, sizeof(pa_operation));
    if (op) {
        op->refcount = 1;
        op->state = PA_OPERATION_DONE;
    }
    return op;
}

static void update_stream_timing(pa_stream *s) {
    gettimeofday(&s->timing.timestamp, NULL);
    s->timing.synchronized_clocks = 1;
    s->timing.playing = (!s->corked && s->started) ? 1 : 0;
    s->timing.write_index_corrupt = 0;
    s->timing.read_index_corrupt = 0;
    s->timing.write_index = (int64_t)s->bytes_written;
    s->timing.source_usec = 0;
    s->timing.transport_usec = 0;
    s->timing.configured_source_usec = 0;
    s->timing.since_underrun = (int64_t)s->bytes_written;

    if (s->corked) {
        /* While corked, buffered bytes = write_index - read_index must reflect prebuf! */
        uint64_t played = (s->bytes_written > s->prebuf_orig_bytes)
                              ? (s->bytes_written - s->prebuf_orig_bytes)
                              : 0;
        s->timing.read_index = (int64_t)played;
        s->timing.sink_usec = 0;
        s->timing.configured_sink_usec = 90000;
        return;
    }

    if (s->sock_fd >= 0) {
        y2_poll_timing(s);
        s->timing.sink_usec = s->sink_usec_reported;
        s->timing.configured_sink_usec = 80000;
        /* Socket counters are S16. Pulse indices use the original sample format.
         * Subtract only in-flight frames. The sink delay is reported separately. */
        uint64_t pending = s->socket_bytes_sent > s->bytes_played_reported
            ? s->socket_bytes_sent - s->bytes_played_reported : 0;
        size_t channels = s->spec.channels ? s->spec.channels : 2;
        uint64_t input_pending = pending / (channels * sizeof(int16_t)) * frame_size(&s->spec);
        uint64_t index = s->bytes_written > input_pending ? s->bytes_written - input_pending : 0;
        if ((int64_t)index > s->timing.read_index) s->timing.read_index = (int64_t)index;
    } else if (s->alsa_pcm && g_alsa.delay) {
        snd_pcm_sframes_t delay_frames = 0;
        if (g_alsa.delay(s->alsa_pcm, &delay_frames) == 0 && delay_frames > 0 && s->spec.rate > 0) {
            uint64_t usec = ((uint64_t)delay_frames * 1000000ULL) / s->spec.rate;
            s->timing.sink_usec = usec;
            s->timing.configured_sink_usec = 92880;
            uint64_t delay_bytes = (uint64_t)delay_frames * frame_size(&s->spec);
            s->timing.read_index = (s->bytes_written > delay_bytes)
                                       ? (int64_t)(s->bytes_written - delay_bytes)
                                       : 0;
        } else {
            s->timing.sink_usec = 0;
            s->timing.read_index = (int64_t)s->bytes_written;
        }
    } else {
        s->timing.sink_usec = 0;
        s->timing.read_index = (int64_t)s->bytes_written;
    }
}

/* Convert incoming PCM (S16LE, FLOAT32LE, or S32LE) to interleaved S16LE. */
static const int16_t *convert_to_s16(pa_stream *s, const void *data, size_t nbytes,
                                     size_t *out_frames, int apply_sw_volume) {
    uint32_t ch = s->spec.channels ? s->spec.channels : 2;
    size_t fsz = frame_size(&s->spec);
    if (fsz == 0 || nbytes < fsz) {
        *out_frames = 0;
        return NULL;
    }
    size_t frames = nbytes / fsz;
    size_t samples = frames * ch;
    if (samples > s->conv_cap) {
        int16_t *nb = (int16_t *)realloc(s->conv_buf, samples * sizeof(int16_t));
        if (!nb) {
            *out_frames = 0;
            return NULL;
        }
        s->conv_buf = nb;
        s->conv_cap = samples;
    }

    float gain = 1.0f;
    if (apply_sw_volume && s->volume.channels > 0) {
        uint64_t sum = 0;
        for (uint8_t i = 0; i < s->volume.channels && i < PA_CHANNELS_MAX; i++) {
            sum += s->volume.values[i];
        }
        float linear = (float)(sum / s->volume.channels) / (float)PA_VOLUME_NORM;
        if (linear < 0.0f) linear = 0.0f;
        if (linear > 1.0f) linear = 1.0f;
        /* PulseAudio volume is cubic */
        gain = linear * linear * linear;
    }

    if (s->spec.format == PA_SAMPLE_S16LE) {
        const int16_t *in = (const int16_t *)data;
        if (!apply_sw_volume || gain >= 0.9999f) {
            *out_frames = frames;
            return in;
        }
        for (size_t i = 0; i < samples; i++) {
            s->conv_buf[i] = (int16_t)((float)in[i] * gain);
        }
    } else if (s->spec.format == PA_SAMPLE_FLOAT32LE) {
        const float *in = (const float *)data;
        for (size_t i = 0; i < samples; i++) {
            float v = in[i] * gain;
            if (v > 1.0f) v = 1.0f;
            if (v < -1.0f) v = -1.0f;
            s->conv_buf[i] = (int16_t)(v * 32767.0f);
        }
    } else if (s->spec.format == PA_SAMPLE_S32LE) {
        const int32_t *in = (const int32_t *)data;
        for (size_t i = 0; i < samples; i++) {
            float v = ((float)(in[i] >> 16)) * gain;
            if (v > 32767.0f) v = 32767.0f;
            if (v < -32768.0f) v = -32768.0f;
            s->conv_buf[i] = (int16_t)v;
        }
    } else {
        memset(s->conv_buf, 0, samples * sizeof(int16_t));
    }

    *out_frames = frames;
    return s->conv_buf;
}

/* ------------------------- Exported PulseAudio API ------------------------- */

pa_threaded_mainloop *pa_threaded_mainloop_new(void) {
    pa_threaded_mainloop *m = (pa_threaded_mainloop *)calloc(1, sizeof(pa_threaded_mainloop));
    if (!m) {
        return NULL;
    }
    pthread_mutexattr_t attr;
    pthread_mutexattr_init(&attr);
    pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_init(&m->lock, &attr);
    pthread_mutexattr_destroy(&attr);
    pthread_cond_init(&m->cond, NULL);
    m->api.userdata = m;
    shim_log("pa_threaded_mainloop_new");
    return m;
}

void pa_threaded_mainloop_free(pa_threaded_mainloop *m) {
    if (!m) return;
    pthread_cond_destroy(&m->cond);
    pthread_mutex_destroy(&m->lock);
    free(m);
}

int pa_threaded_mainloop_start(pa_threaded_mainloop *m) {
    if (!m) return -1;
    m->running = 1;
    return 0;
}

void pa_threaded_mainloop_stop(pa_threaded_mainloop *m) {
    if (!m) return;
    m->running = 0;
}

void pa_threaded_mainloop_lock(pa_threaded_mainloop *m) {
    if (m) pthread_mutex_lock(&m->lock);
}

void pa_threaded_mainloop_unlock(pa_threaded_mainloop *m) {
    if (m) pthread_mutex_unlock(&m->lock);
}

void pa_threaded_mainloop_wait(pa_threaded_mainloop *m) {
    if (!m) return;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    ts.tv_nsec += 50 * 1000000L;
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    pthread_cond_timedwait(&m->cond, &m->lock, &ts);
}

void pa_threaded_mainloop_signal(pa_threaded_mainloop *m, int wait_for_accept) {
    (void)wait_for_accept;
    if (m) pthread_cond_broadcast(&m->cond);
}

pa_mainloop_api *pa_threaded_mainloop_get_api(pa_threaded_mainloop *m) {
    return m ? &m->api : NULL;
}

/* ------------------------- Context API ------------------------- */

pa_context *pa_context_new(pa_mainloop_api *mainloop, const char *name) {
    (void)name;
    pa_context *c = (pa_context *)calloc(1, sizeof(pa_context));
    if (!c) return NULL;
    c->refcount = 1;
    c->ml = mainloop ? (pa_threaded_mainloop *)mainloop->userdata : NULL;
    c->state = PA_CONTEXT_UNCONNECTED;
    shim_log("pa_context_new(%s)", name ? name : "");
    return c;
}

void pa_context_unref(pa_context *c) {
    if (!c) return;
    if (--c->refcount <= 0) {
        free(c);
    }
}

void pa_context_set_state_callback(pa_context *c, pa_context_notify_cb_t cb, void *userdata) {
    if (!c) return;
    c->state_cb = cb;
    c->state_ud = userdata;
}

void pa_context_set_subscribe_callback(pa_context *c, pa_context_subscribe_cb_t cb, void *userdata) {
    if (!c) return;
    c->sub_cb = cb;
    c->sub_ud = userdata;
}

pa_operation *pa_context_subscribe(pa_context *c, int m, pa_context_success_cb_t cb, void *userdata) {
    (void)m;
    if (cb) cb(c, 1, userdata);
    return op_done_new();
}

int pa_context_connect(pa_context *c, const char *server, int flags, const void *api) {
    (void)server;
    (void)flags;
    (void)api;
    if (!c) return -1;
    c->state = PA_CONTEXT_READY;
    shim_log("pa_context_connect -> READY");
    if (c->state_cb) {
        c->state_cb(c, c->state_ud);
    }
    if (c->ml) {
        pa_threaded_mainloop_signal(c->ml, 0);
    }
    return 0;
}

void pa_context_disconnect(pa_context *c) {
    if (!c) return;
    c->state = PA_CONTEXT_TERMINATED;
    if (c->state_cb) {
        c->state_cb(c, c->state_ud);
    }
}

pa_context_state_t pa_context_get_state(const pa_context *c) {
    return c ? c->state : PA_CONTEXT_FAILED;
}

int pa_context_errno(const pa_context *c) {
    return c ? c->last_errno : 0;
}

pa_operation *pa_context_get_sink_input_info(pa_context *c, uint32_t idx,
                                             pa_sink_input_info_cb_t cb, void *userdata) {
    if (cb) {
        if (c && c->active_stream) {
            pa_sink_input_info info;
            memset(&info, 0, sizeof(info));
            info.index = idx;
            info.name = c->active_stream->name;
            info.sample_spec = c->active_stream->spec;
            info.channel_map = c->active_stream->cmap;
            info.volume = c->active_stream->volume;
            info.corked = c->active_stream->corked;
            info.has_volume = 1;
            info.volume_writable = 1;
            cb(c, &info, 0, userdata);
        }
        cb(c, NULL, 1, userdata);
    }
    return op_done_new();
}

pa_operation *pa_context_set_sink_input_volume(pa_context *c, uint32_t idx,
                                               const pa_cvolume *volume,
                                               pa_context_success_cb_t cb, void *userdata) {
    (void)idx;
    if (c && c->active_stream && volume) {
        c->active_stream->volume = *volume;
        if (c->active_stream->sock_fd >= 0) {
            uint32_t avg = volume->channels > 0 ? volume->values[0] : PA_VOLUME_NORM;
            y2_send_frame(c->active_stream->sock_fd, Y2_CMD_VOLUME, &avg, sizeof(avg));
        }
    }
    if (cb) cb(c, 1, userdata);
    return op_done_new();
}

/* ------------------------- Stream API ------------------------- */

pa_stream *pa_stream_new_with_proplist(pa_context *c, const char *name, const pa_sample_spec *ss,
                                       const pa_channel_map *map, pa_proplist *p) {
    (void)p;
    pa_stream *s = (pa_stream *)calloc(1, sizeof(pa_stream));
    if (!s) return NULL;
    s->refcount = 1;
    s->ctx = c;
    s->index = 1;
    s->sock_fd = -1;
    s->state = PA_STREAM_UNCONNECTED;
    if (name) {
        strncpy(s->name, name, sizeof(s->name) - 1);
    }
    if (ss) {
        s->spec = *ss;
    } else {
        s->spec.format = PA_SAMPLE_S16LE;
        s->spec.rate = 44100;
        s->spec.channels = 2;
    }
    if (map) {
        s->cmap = *map;
    } else {
        s->cmap.channels = s->spec.channels;
    }
    s->volume.channels = s->spec.channels;
    for (uint8_t i = 0; i < s->volume.channels && i < PA_CHANNELS_MAX; i++) {
        s->volume.values[i] = PA_VOLUME_NORM;
    }
    if (c) {
        c->active_stream = s;
    }
    shim_log("pa_stream_new(name=%s, fmt=%d, rate=%u, ch=%u)",
             s->name, (int)s->spec.format, s->spec.rate, s->spec.channels);
    return s;
}

pa_stream *pa_stream_new(pa_context *c, const char *name, const pa_sample_spec *ss,
                         const pa_channel_map *map) {
    return pa_stream_new_with_proplist(c, name, ss, map, NULL);
}

void pa_stream_unref(pa_stream *p) {
    if (!p) return;
    if (--p->refcount <= 0) {
        if (p->sock_fd >= 0) {
            y2_send_frame(p->sock_fd, Y2_CMD_CLOSE, NULL, 0);
            close(p->sock_fd);
            p->sock_fd = -1;
        }
        if (p->alsa_pcm && g_alsa.close) {
            g_alsa.close(p->alsa_pcm);
            p->alsa_pcm = NULL;
        }
        if (p->ctx && p->ctx->active_stream == p) {
            p->ctx->active_stream = NULL;
        }
        free(p->conv_buf);
        free(p->prebuf);
        free(p);
    }
}

void pa_stream_set_state_callback(pa_stream *p, pa_stream_notify_cb_t cb, void *userdata) {
    if (!p) return;
    p->state_cb = cb;
    p->state_ud = userdata;
}

void pa_stream_set_started_callback(pa_stream *p, pa_stream_notify_cb_t cb, void *userdata) {
    if (!p) return;
    p->started_cb = cb;
    p->started_ud = userdata;
}

void pa_stream_set_underflow_callback(pa_stream *p, pa_stream_notify_cb_t cb, void *userdata) {
    if (!p) return;
    p->underflow_cb = cb;
    p->underflow_ud = userdata;
}

int pa_stream_connect_playback(pa_stream *p, const char *dev, const pa_buffer_attr *attr,
                               int flags, const pa_cvolume *volume, pa_stream *sync_stream) {
    (void)dev;
    (void)attr;
    (void)sync_stream;
    if (!p) return -1;
    if (volume) {
        p->volume = *volume;
    }
    /* PA_STREAM_START_CORKED = 0x0001 */
    p->corked = (flags & 0x0001) ? 1 : 0;
    p->start_mono_ms = monotonic_ms();

    const char *sock_path = getenv("Y2_PULSE_SOCKET");
    if (sock_path && sock_path[0] != '\0') {
        p->sock_fd = y2_connect_socket(sock_path);
        if (p->sock_fd < 0) {
            p->state = PA_STREAM_FAILED;
            if (p->state_cb) p->state_cb(p, p->state_ud);
            return -1;
        }
        y2_open_payload_t open_msg;
        open_msg.rate = p->spec.rate ? p->spec.rate : 44100;
        open_msg.channels = p->spec.channels ? p->spec.channels : 2;
        open_msg.format = 1; /* S16LE */
        if (y2_send_frame(p->sock_fd, Y2_CMD_OPEN, &open_msg, sizeof(open_msg)) < 0) {
            close(p->sock_fd);
            p->sock_fd = -1;
            p->state = PA_STREAM_FAILED;
            if (p->state_cb) p->state_cb(p, p->state_ud);
            return -1;
        }
        shim_log("stream connected to Y2 socket %s", sock_path);
    } else {
        pthread_once(&g_alsa_once, init_alsa_api);
        const char *alsa_dev = getenv("Y2_PULSE_ALSA_DEVICE");
        if (!alsa_dev || alsa_dev[0] == '\0') {
            alsa_dev = "default";
        }
        if (g_alsa.open && g_alsa.set_params) {
            /* SND_PCM_STREAM_PLAYBACK = 0, SND_PCM_FORMAT_S16_LE = 2,
               SND_PCM_ACCESS_RW_INTERLEAVED = 3 */
            int rc = g_alsa.open(&p->alsa_pcm, alsa_dev, 0, 0);
            if (rc == 0) {
                rc = g_alsa.set_params(p->alsa_pcm, 2, 3,
                                       p->spec.channels ? p->spec.channels : 2,
                                       p->spec.rate ? p->spec.rate : 44100,
                                       1, 90000);
                if (rc < 0) {
                    shim_log("ALSA set_params failed: %d", rc);
                    g_alsa.close(p->alsa_pcm);
                    p->alsa_pcm = NULL;
                } else {
                    shim_log("stream connected to ALSA %s", alsa_dev);
                }
            } else {
                shim_log("ALSA open(%s) failed: %d", alsa_dev, rc);
            }
        }
    }

    p->state = PA_STREAM_READY;
    update_stream_timing(p);
    if (p->state_cb) {
        p->state_cb(p, p->state_ud);
    }
    if (p->ctx && p->ctx->ml) {
        pa_threaded_mainloop_signal(p->ctx->ml, 0);
    }
    return 0;
}

int pa_stream_disconnect(pa_stream *p) {
    if (!p) return -1;
    if (p->sock_fd >= 0) {
        y2_send_frame(p->sock_fd, Y2_CMD_CLOSE, NULL, 0);
        close(p->sock_fd);
        p->sock_fd = -1;
    }
    if (p->alsa_pcm && g_alsa.close) {
        if (g_alsa.drop) g_alsa.drop(p->alsa_pcm);
        g_alsa.close(p->alsa_pcm);
        p->alsa_pcm = NULL;
    }
    p->state = PA_STREAM_TERMINATED;
    if (p->state_cb) {
        p->state_cb(p, p->state_ud);
    }
    return 0;
}

pa_stream_state_t pa_stream_get_state(const pa_stream *p) {
    return p ? p->state : PA_STREAM_FAILED;
}

uint32_t pa_stream_get_index(const pa_stream *p) {
    return p ? p->index : PA_INVALID_INDEX;
}

int pa_stream_is_corked(const pa_stream *p) {
    return p ? p->corked : 0;
}

static int output_s16_bytes(pa_stream *p, const uint8_t *s16_data, size_t s16_bytes) {
    if (!p || !s16_data || s16_bytes == 0) {
        return 0;
    }
    uint32_t ch = p->spec.channels ? p->spec.channels : 2;
    size_t frames = s16_bytes / (ch * sizeof(int16_t));
    if (frames == 0) {
        return 0;
    }
    if (p->sock_fd >= 0) {
        const size_t max_chunk = 16384;
        size_t off = 0;
        while (off < s16_bytes) {
            size_t chunk = s16_bytes - off;
            if (chunk > max_chunk) {
                chunk = max_chunk;
            }
            if (y2_send_frame(p->sock_fd, Y2_CMD_PCM, s16_data + off, (uint32_t)chunk) < 0) {
                shim_log("socket write failed");
                return -1;
            }
            p->socket_bytes_sent += chunk;
            off += chunk;
        }
        y2_poll_timing(p);
    } else if (p->alsa_pcm && g_alsa.writei) {
        size_t left = frames;
        const int16_t *cur = (const int16_t *)s16_data;
        while (left > 0) {
            snd_pcm_sframes_t w = g_alsa.writei(p->alsa_pcm, cur, (snd_pcm_uframes_t)left);
            if (w == -EPIPE) {
                if (p->underflow_cb) p->underflow_cb(p, p->underflow_ud);
                if (g_alsa.prepare) g_alsa.prepare(p->alsa_pcm);
                continue;
            }
            if (w < 0) {
                if (g_alsa.prepare) g_alsa.prepare(p->alsa_pcm);
                break;
            }
            cur += (size_t)w * ch;
            left -= (size_t)w;
        }
    }
    return 0;
}

pa_operation *pa_stream_cork(pa_stream *p, int b, pa_stream_success_cb_t cb, void *userdata) {
    if (p) {
        int was_corked = p->corked;
        p->corked = b ? 1 : 0;
        if (p->corked) p->started = 0;
        shim_log("pa_stream_cork(%d) prebuf=%zu", p->corked, p->prebuf_len);
        if (p->sock_fd >= 0) {
            uint32_t val = (uint32_t)p->corked;
            y2_send_frame(p->sock_fd, Y2_CMD_CORK, &val, sizeof(val));
        } else if (p->alsa_pcm && p->corked && g_alsa.drop) {
            g_alsa.drop(p->alsa_pcm);
            if (g_alsa.prepare) g_alsa.prepare(p->alsa_pcm);
        }
        if (was_corked && !p->corked && p->prebuf_len > 0) {
            output_s16_bytes(p, p->prebuf, p->prebuf_len);
            p->prebuf_len = 0;
            p->prebuf_orig_bytes = 0;
            if (!p->started) {
                p->started = 1;
                if (p->started_cb) p->started_cb(p, p->started_ud);
            }
        }
        update_stream_timing(p);
    }
    if (cb) cb(p, 1, userdata);
    return op_done_new();
}

pa_operation *pa_stream_flush(pa_stream *p, pa_stream_success_cb_t cb, void *userdata) {
    if (p) {
        shim_log("pa_stream_flush");
        p->prebuf_len = 0;
        p->prebuf_orig_bytes = 0;
        if (p->sock_fd >= 0) {
            y2_send_frame(p->sock_fd, Y2_CMD_FLUSH, NULL, 0);
        } else if (p->alsa_pcm && g_alsa.drop) {
            g_alsa.drop(p->alsa_pcm);
            if (g_alsa.prepare) g_alsa.prepare(p->alsa_pcm);
        }
        p->started = 0;
        p->timing.read_index = (int64_t)p->bytes_written;
        p->sink_usec_reported = 0;
        update_stream_timing(p);
    }
    if (cb) cb(p, 1, userdata);
    return op_done_new();
}

size_t pa_stream_writable_size(const pa_stream *p) {
    if (!p || p->state != PA_STREAM_READY) {
        return 0;
    }
    if (p->corked) {
        const size_t max_prebuf = 256 * 1024;
        if (p->prebuf_len >= max_prebuf) {
            return 0;
        }
        size_t free_s16 = max_prebuf - p->prebuf_len;
        /* Scale back to input sample format bytes (e.g. FLOAT32LE is 2x S16LE) */
        size_t mult = (sample_size(p->spec.format) == 4) ? 2 : 1;
        size_t avail = free_s16 * mult;
        return avail > 32768 ? 32768 : avail;
    }
    if (p->alsa_pcm && g_alsa.avail_update) {
        snd_pcm_sframes_t avail = g_alsa.avail_update(p->alsa_pcm);
        if (avail > 0) {
            return (size_t)avail * frame_size(&p->spec);
        }
    }
    /* ~46 ms chunk at 44100 Hz stereo (8192 bytes S16LE / 16384 bytes F32LE) */
    return 16384;
}

int pa_stream_write(pa_stream *p, const void *data, size_t nbytes, pa_free_cb_t free_cb,
                    int64_t offset, pa_seek_mode_t seek) {
    (void)offset;
    (void)seek;
    if (!p || !data || nbytes == 0) {
        if (free_cb && data) free_cb((void *)data);
        return 0;
    }
    size_t frames = 0;
    int apply_sw_vol = (p->sock_fd < 0);
    const int16_t *pcm = convert_to_s16(p, data, nbytes, &frames, apply_sw_vol);
    if (pcm && frames > 0) {
        size_t s16_bytes = frames * (p->spec.channels ? p->spec.channels : 2) * sizeof(int16_t);
        if (p->corked) {
            size_t need = p->prebuf_len + s16_bytes;
            if (need > p->prebuf_cap) {
                size_t new_cap = need < 65536 ? 65536 : need * 2;
                uint8_t *nb = (uint8_t *)realloc(p->prebuf, new_cap);
                if (nb) {
                    p->prebuf = nb;
                    p->prebuf_cap = new_cap;
                }
            }
            if (p->prebuf && p->prebuf_len + s16_bytes <= p->prebuf_cap) {
                memcpy(p->prebuf + p->prebuf_len, pcm, s16_bytes);
                p->prebuf_len += s16_bytes;
                p->prebuf_orig_bytes += nbytes;
            }
            p->bytes_written += nbytes;
            update_stream_timing(p);
        } else {
            if (output_s16_bytes(p, (const uint8_t *)pcm, s16_bytes) < 0) {
                if (free_cb) free_cb((void *)data);
                return -1;
            }
            p->bytes_written += nbytes;
            if (!p->started) {
                p->started = 1;
                if (p->started_cb) {
                    p->started_cb(p, p->started_ud);
                }
            }
            update_stream_timing(p);
        }
    }
    if (free_cb) {
        free_cb((void *)data);
    }
    return 0;
}

const pa_timing_info *pa_stream_get_timing_info(pa_stream *p) {
    if (!p) return NULL;
    update_stream_timing(p);
    return &p->timing;
}

pa_operation *pa_stream_update_timing_info(pa_stream *p, pa_stream_success_cb_t cb, void *userdata) {
    if (p) {
        update_stream_timing(p);
    }
    if (cb) cb(p, 1, userdata);
    return op_done_new();
}

/* ------------------------- Operation / Proplist / Volume / Util ------------------------- */

pa_operation_state_t pa_operation_get_state(const pa_operation *o) {
    return o ? o->state : PA_OPERATION_CANCELLED;
}

void pa_operation_unref(pa_operation *o) {
    if (!o) return;
    if (--o->refcount <= 0) {
        free(o);
    }
}

pa_proplist *pa_proplist_new(void) {
    return (pa_proplist *)calloc(1, sizeof(pa_proplist));
}

void pa_proplist_free(pa_proplist *p) {
    free(p);
}

int pa_proplist_sets(pa_proplist *p, const char *key, const char *value) {
    (void)p;
    (void)key;
    (void)value;
    return 0;
}

pa_volume_t pa_cvolume_avg(const pa_cvolume *a) {
    if (!a || a->channels == 0) return PA_VOLUME_NORM;
    uint64_t sum = 0;
    for (uint8_t i = 0; i < a->channels && i < PA_CHANNELS_MAX; i++) {
        sum += a->values[i];
    }
    return (pa_volume_t)(sum / a->channels);
}

pa_cvolume *pa_cvolume_set(pa_cvolume *a, unsigned channels, pa_volume_t v) {
    if (!a) return NULL;
    if (channels > PA_CHANNELS_MAX) channels = PA_CHANNELS_MAX;
    a->channels = (uint8_t)channels;
    for (unsigned i = 0; i < channels; i++) {
        a->values[i] = v;
    }
    return a;
}

struct timeval *pa_gettimeofday(struct timeval *tv) {
    if (!tv) return NULL;
    gettimeofday(tv, NULL);
    return tv;
}

pa_usec_t pa_timeval_diff(const struct timeval *a, const struct timeval *b) {
    if (!a || !b) return 0;
    int64_t sec = (int64_t)a->tv_sec - (int64_t)b->tv_sec;
    int64_t usec = (int64_t)a->tv_usec - (int64_t)b->tv_usec;
    int64_t total = sec * 1000000LL + usec;
    return total > 0 ? (pa_usec_t)total : 0;
}

size_t pa_usec_to_bytes(pa_usec_t t, const pa_sample_spec *spec) {
    if (!spec || spec->rate == 0) return 0;
    size_t fsz = frame_size(spec);
    uint64_t frames = (t * (uint64_t)spec->rate) / 1000000ULL;
    return (size_t)(frames * fsz);
}

const char *pa_strerror(int error) {
    (void)error;
    return "PulseAudio shim error";
}
