/*
 * Math.tanh 持续比对（third_party/rquickjs-sys/PATCHES.md P10）：在参考机器（CI reference job，
 * 与 Chrome 158 生成参考答案的是同一种 runner）上调用系统 glibc 的 tanh，输出「输入 结果」两列十六进制位模式，
 * 由 fl_script 的 `tanh_matches_reference_glibc` 测试与引擎里 QuickJS 的 Math.tanh 逐位比较。
 * 不一致即判红，同时是 runner 的 glibc 变化哨兵。
 *
 * 输入覆盖：
 * - 固定种子的伪随机：|x| 在 2^-60 .. 32 之间按指数均匀分布，正负各半；
 * - expm1 归约里 k = (int)(invln2 * a ± 0.5) 的取整边界附近：tanh 调用 expm1(2|x|)（|x| >= 1）或
 *   expm1(-2|x|)（|x| < 1），对每个 n 取 a = (n - 0.5) * ln2 两侧各若干 ulp，换算回 x = ±a / 2；
 * - 各分支阈值两侧：tanh 的 2^-55、1、22，expm1 的 0.5 ln2、1.5 ln2、56 ln2 与 2^-54；
 * - 特殊值：±0、±最小次正规数、±最小正规数、±最大有限数、±Inf、NaN。
 *
 * 编译：gcc -O2 -fno-builtin -o tanh_ref tanh_ref.c -lm（不要加 -ffast-math；-fno-builtin 防止编译器在编译期
 * 折叠或内联 tanh，CI 另用 `nm -D` 断言 tanh 是从 glibc 动态导入的）。用法：tanh_ref > pairs.txt
 */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static uint64_t bits(double x) {
  uint64_t u;
  memcpy(&u, &x, sizeof u);
  return u;
}

static double from_bits(uint64_t u) {
  double x;
  memcpy(&x, &u, sizeof x);
  return x;
}

static unsigned long count;

static void emit(double x) {
  printf("%016llx %016llx\n", (unsigned long long)bits(x), (unsigned long long)bits(tanh(x)));
  count++;
}

/* x 本身与两侧各 span 个 ulp，正负都输出。 */
static void around(double x, int span) {
  double lo = x, hi = x;
  int i;
  emit(x);
  emit(-x);
  for (i = 0; i < span; i++) {
    lo = nextafter(lo, 0.0);
    hi = nextafter(hi, INFINITY);
    emit(lo);
    emit(-lo);
    emit(hi);
    emit(-hi);
  }
}

static uint64_t rng = 0x9e3779b97f4a7c15ULL;

static uint64_t next_u64(void) {
  /* xorshift64*：只用整数运算，序列与平台无关。 */
  rng ^= rng >> 12;
  rng ^= rng << 25;
  rng ^= rng >> 27;
  return rng * 0x2545f4914f6cdd1dULL;
}

int main(void) {
  const double ln2 = 0.6931471805599453;
  int n, i;

  /* 伪随机：指数在 [-60, 5) 均匀，尾数随机。 */
  for (i = 0; i < 40000; i++) {
    uint64_t r = next_u64();
    uint64_t e = (uint64_t)(1023 - 60 + (int)((r >> 53) % 65));
    uint64_t sign = (r >> 52) & 1;
    emit(from_bits((sign << 63) | (e << 52) | (next_u64() & 0xfffffffffffffULL)));
  }

  /* k 的取整边界：a = (n - 0.5) * ln2，a ∈ (0, 44] 覆盖 |x| < 22 的全部 k。 */
  for (n = 1; n <= 64; n++) {
    double a = ((double)n - 0.5) * ln2;
    if (a / 2.0 >= 22.0) break;
    around(a / 2.0, 24);
  }
  /* 同一批边界上 k 的整数点（归约后 x ≈ 0、r 最小）。 */
  for (n = 1; n <= 64; n++) {
    double a = (double)n * ln2;
    if (a / 2.0 >= 22.0) break;
    around(a / 2.0, 8);
  }

  /* 分支阈值。 */
  around(ldexp(1.0, -55), 16);
  around(1.0, 32);
  around(22.0, 16);
  around(0.5 * ln2 / 2.0, 16);           /* expm1 的 |a| = 0.5 ln2（hx 0x3fd62e42） */
  around(from_bits(0x3FF0A2B200000000ULL) / 2.0, 16); /* expm1 的 |a| = 1.5 ln2（hx 0x3FF0A2B2） */
  around(56.0 * ln2 / 2.0, 16);
  around(ldexp(1.0, -55), 4);            /* expm1 的 2^-54 = 2|x| */

  /* 特殊值。 */
  emit(0.0);
  emit(-0.0);
  emit(from_bits(1));
  emit(-from_bits(1));
  emit(from_bits(0x0010000000000000ULL));
  emit(-from_bits(0x0010000000000000ULL));
  emit(from_bits(0x7fefffffffffffffULL));
  emit(-from_bits(0x7fefffffffffffffULL));
  emit(INFINITY);
  emit(-INFINITY);
  emit(NAN);

  fprintf(stderr, "tanh_ref: %lu inputs\n", count);
  return 0;
}
