/* First user program for the Glimmer kernel: an ordinary Linux program,
   statically linked against glibc. Exercises printf/stdio, malloc (brk and
   mmap), a pthread (clone, futex, TLS) and SSE floating point. */
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int shared;

static void *worker(void *arg) {
    for (int i = 0; i < 1000; i++) __atomic_add_fetch(&shared, 1, __ATOMIC_SEQ_CST);
    return (void *)42;
}

int main(int argc, char **argv) {
    printf("Hello from a Linux program on the Glimmer kernel (%s)\n", argc > 1 ? argv[1] : "");
    char *p = malloc(4 << 20);
    memset(p, 7, 4 << 20);
    pthread_t t;
    void *r = 0;
    if (pthread_create(&t, 0, worker, 0) != 0) {
        printf("pthread_create failed\n");
        return 2;
    }
    pthread_join(t, &r);
    double x = 1.5;
    for (int i = 0; i < 10; i++) x *= 1.1;
    printf("thread returned %ld, counter %d, float %.4f, heap byte %d\n", (long)r, shared, x, p[12345]);
    return (r == (void *)42 && shared == 1000 && p[4000000] == 7) ? 0 : 1;
}
