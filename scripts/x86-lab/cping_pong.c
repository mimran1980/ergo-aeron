// Like cping/cpong, but with one exclusive publication and subscription per
// stream pair, no assembler, and the same deadline and echo checks as matrix_ipc.
#include <aeronc.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef NDEBUG
#error Build with -DNDEBUG
#endif

enum { REWARM = 1000 };

typedef struct {
    int64_t due, ns;
} sample;

typedef struct {
    aeron_exclusive_publication_t *tx;
    aeron_subscription_t *rx;
    int64_t next;
} lane;

typedef struct {
    lane *lanes;
    size_t streams, size, sent;
    sample *samples;
} run;

typedef struct {
    int64_t seq, due;
    uint8_t padding[1008];
} message;

static void check(int result)
{
    if (result < 0) {
        fprintf(stderr, "Aeron: %s\n", aeron_errmsg());
        exit(1);
    }
}

static void barrier(const char *stage)
{
    puts(stage);
    fflush(stdout);
    if (getchar() != '\n') exit(1);
}

static bool offer(lane *l, const uint8_t *data, size_t len)
{
    int64_t pos = aeron_exclusive_publication_offer(l->tx, data, len, NULL, NULL);
    if (pos < AERON_PUBLICATION_ADMIN_ACTION) check(-1);
    return pos >= 0;
}

static void echo(void *arg, const uint8_t *data, size_t len, aeron_header_t *header)
{
    (void)header;
    run *r = arg;
    if (len != r->size) exit(1);
    while (!offer(r->lanes, data, len)) {}
}

static void receive(void *arg, const uint8_t *data, size_t len, aeron_header_t *header)
{
    (void)header;
    int64_t end = aeron_nano_clock();
    run *r = arg;
    if (len != r->size) exit(1);
    int64_t seq, due;
    memcpy(&seq, data, 8);
    memcpy(&due, data + 8, 8);
    if (seq != r->lanes->next || (size_t)seq >= r->sent) exit(1);
    r->samples[seq] = (sample){due, end - due};
    r->lanes->next += r->streams;
}

static sample exchange(run r, bool ping, size_t count, int64_t interval)
{
    message msg = {0};
    lane *lanes = r.lanes;
    for (size_t i = 0; i < r.streams; ++i) lanes[i].next = i;
    int64_t start = aeron_nano_clock(), due = start;
    size_t received = 0;
    while (received < count) {
        if (ping && r.sent < count && (interval || received == r.sent)) {
            int64_t now = aeron_nano_clock();
            if (!interval) due = now;
            if (now >= due) {
                msg.seq = r.sent;
                msg.due = due;
                if (offer(&lanes[r.sent % r.streams], (uint8_t *)&msg, r.size)) {
                    ++r.sent;
                    due += interval;
                }
            }
        }
        for (size_t i = 0; i < r.streams; ++i) {
            r.lanes = &lanes[i];
            int n = aeron_subscription_poll(lanes[i].rx, ping ? receive : echo, &r, 1);
            check(n);
            received += n;
        }
    }
    return (sample){start, aeron_nano_clock() - start};
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--clock")) {
        int64_t start = aeron_nano_clock();
        for (int i = 0; i < 1000000; ++i) aeron_nano_clock();
        printf("%.2f ns per clock read\n", (aeron_nano_clock() - start) / 1e6);
        return 0;
    }
    if (argc != 7) return 2;
    bool ping = !strcmp(argv[1], "ping");
    size_t streams = strtoul(argv[2], NULL, 10), size = strtoul(argv[3], NULL, 10);
    int64_t interval = strtoll(argv[4], NULL, 10);
    size_t warmup = strtoul(argv[5], NULL, 10), count = strtoul(argv[6], NULL, 10);
    if (!streams || streams > 4 || size < 16 || size > sizeof(message) || warmup > count || count < REWARM) return 2;

    aeron_context_t *ctx;
    aeron_t *client;
    check(aeron_context_init(&ctx));
    check(aeron_context_set_pre_touch_mapped_memory(ctx, true));
    check(aeron_init(&client, ctx));
    check(aeron_start(client));
    lane lanes[4] = {0};
    for (size_t i = 0; i < streams; ++i) {
        int base = 100 + 2 * i;
        aeron_async_add_exclusive_publication_t *pub;
        aeron_async_add_subscription_t *sub;
        aeron_publication_constants_t constants;
        check(aeron_async_add_exclusive_publication(&pub, client, "aeron:ipc", base + !ping));
        while (!lanes[i].tx) check(aeron_async_add_exclusive_publication_poll(&lanes[i].tx, pub));
        check(aeron_async_add_subscription(&sub, client, "aeron:ipc", base + ping, NULL, NULL, NULL, NULL));
        while (!lanes[i].rx) check(aeron_async_add_subscription_poll(&lanes[i].rx, sub));
        check(aeron_exclusive_publication_constants(lanes[i].tx, &constants));
        if (size > constants.max_payload_length) return 1;
    }
    for (size_t i = 0; i < streams; ++i)
        while (!aeron_exclusive_publication_is_connected(lanes[i].tx) ||
               !aeron_subscription_is_connected(lanes[i].rx)) sched_yield();

    barrier("ready NDEBUG");
    run r = {lanes, streams, size, 0, NULL};
    if (ping) {
        r.samples = calloc(count, sizeof(sample));
        if (!r.samples) return 1;
        memset(r.samples, -1, count * sizeof(sample));
        exchange(r, true, warmup, interval);
        barrier("warm");
        exchange(r, true, REWARM, interval);
        sample timing = exchange(r, true, count, interval);
        barrier("done");
        if (fwrite(&timing, sizeof(sample), 1, stdout) != 1 ||
            fwrite(r.samples, sizeof(sample), count, stdout) != count) return 1;
        free(r.samples);
    } else {
        exchange(r, false, warmup + REWARM + count, interval);
        barrier("done");
    }
    check(aeron_close(client));
    check(aeron_context_close(ctx));
    return 0;
}
