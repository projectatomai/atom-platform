/* Dynamic-linking test for linux-abi: ld-linux maps libc, then we dlopen
   libm and call into it from a second thread, the way libcuda loads. */
#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>

static double (*sqrt_fn)(double);
static void *worker(void *arg) { *(double *)arg = sqrt_fn(2.0); return NULL; }

int main(void) {
  void *m = dlopen("libm.so.6", RTLD_NOW);
  if (!m) { printf("dlopen failed: %s\n", dlerror()); return 1; }
  sqrt_fn = (double (*)(double))dlsym(m, "sqrt");
  double r = 0; pthread_t t;
  pthread_create(&t, NULL, worker, &r);
  pthread_join(t, NULL);
  printf("hello from dlopen'd libm: %f\n", r);
  return r > 1.41 && r < 1.42 ? 0 : 2;
}
