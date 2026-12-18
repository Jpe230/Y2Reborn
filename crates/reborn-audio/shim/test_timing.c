/* Host regression test. Build with cc test_timing.c -ldl -lpthread -lm. */
#include "pulse_shim.c"
#include <assert.h>

static void count_start(pa_stream *stream, void *data) {
    (void)stream;
    ++*(int *)data;
}

int main(void) {
    int fd[2], starts = 0;
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
    pa_stream s = {0};
    s.sock_fd = fd[0];
    s.spec.channels = 2;
    s.spec.rate = 44100;
    s.spec.format = PA_SAMPLE_FLOAT32LE;
    pa_stream_set_started_callback(&s, count_start, &starts);
    float audio[64] = {0};
    assert(pa_stream_write(&s, audio, sizeof(audio), NULL, 0, 0) == 0);
    assert(starts == 1);
    y2_timing_reply_t reply = {50000, sizeof(audio) / 2};
    const uint8_t *bytes = (const uint8_t *)&reply;
    assert(write(fd[1], bytes, 5) == 5);
    update_stream_timing(&s);
    assert(s.timing.read_index == 0);
    assert(write(fd[1], bytes + 5, 11) == 11);
    update_stream_timing(&s);
    assert(s.timing.read_index == sizeof(audio));
    assert(s.timing.sink_usec == 50000);
    pa_operation_unref(pa_stream_flush(&s, NULL, NULL));
    assert(pa_stream_write(&s, audio, sizeof(audio), NULL, 0, 0) == 0);
    assert(starts == 2);
    pa_operation_unref(pa_stream_cork(&s, 1, NULL, NULL));
    assert(pa_stream_write(&s, audio, sizeof(audio), NULL, 0, 0) == 0);
    assert(starts == 2);
    pa_operation_unref(pa_stream_cork(&s, 0, NULL, NULL));
    assert(starts == 3);
    free(s.conv_buf);
    free(s.prebuf);
    close(fd[0]);
    close(fd[1]);
}
