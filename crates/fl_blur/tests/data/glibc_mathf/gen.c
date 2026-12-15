// 生成 glibc_mathf 的 golden 向量：在参考端同版本的 glibc（2.43，x86-64，带 FMA）上调用
// 单精度函数，把输入与结果的位模式写成十六进制文本。测试（tests/glibc_mathf_golden.rs）逐位比对。
//
// 生成命令（WSL 发行版 fl-local-ref：Ubuntu 26.04，glibc 2.43，CPU 有 FMA，与参考端一致）：
//
//   wsl -d fl-local-ref -- bash -c 'cd /mnt/<仓库路径>/crates/fl_blur/tests/data/glibc_mathf && gcc -O2 -fno-builtin -Wall -o /tmp/gen gen.c -lm && /tmp/gen .'
//
// 每个输出文件一行一个样本：单参数函数为 `xxxxxxxx rrrrrrrr`，powf / atan2f 为
// `xxxxxxxx yyyyyyyy rrrrrrrr`（atan2f 的参数顺序同 C：先 y 后 x）。
// 取样是确定性的（固定种子的 xorshift），重新生成结果不变。
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static uint64_t state = 0x9e3779b97f4a7c15ull;

static uint32_t next(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return (uint32_t)(state >> 16);
}

static float f(uint32_t bits) {
    float v;
    memcpy(&v, &bits, 4);
    return v;
}

static uint32_t b(float v) {
    uint32_t bits;
    memcpy(&bits, &v, 4);
    return bits;
}

// [lo, hi) 内均匀的单精度数。
static float uniform(float lo, float hi) {
    return lo + (hi - lo) * (float)((next() >> 8) * (1.0 / 16777216.0));
}

// 各函数共用的特殊输入：±0、±次正规数、±最小正规数、±1、±最大值、±无穷、安静 / 信号 NaN。
static const uint32_t SPECIALS[] = {
    0x00000000, 0x80000000, 0x00000001, 0x80000001, 0x00000002, 0x007fffff, 0x807fffff,
    0x00800000, 0x80800000, 0x3f800000, 0xbf800000, 0x3f7fffff, 0x3f800001, 0x40000000,
    0xc0000000, 0x3f000000, 0xbf000000, 0x40400000, 0xc0400000, 0x7f7fffff, 0xff7fffff,
    0x7f800000, 0xff800000, 0x7fc00000, 0xffc00000, 0x7fa00000, 0xffa00000, 0x7f800001,
    0x3e800000, 0x41200000, 0x42c80000, 0x4b000000, 0x4b800000, 0xcb000000, 0x4f000000,
    0x3dcccccd, 0x3eaaaaab, 0x40490fdb, 0x3fc90fdb, 0x3f490fdb,
};
#define NSPECIALS (sizeof SPECIALS / sizeof SPECIALS[0])

typedef float (*unary)(float);

static FILE *open_out(const char *dir, const char *name) {
    char path[512];
    snprintf(path, sizeof path, "%s/%s.txt", dir, name);
    FILE *out = fopen(path, "w");
    if (!out) {
        perror(path);
    }
    return out;
}

static void put1(FILE *out, unary fn, float x) {
    volatile float vx = x;
    fprintf(out, "%08x %08x\n", b(vx), b(fn(vx)));
}

static void put2(FILE *out, float (*fn)(float, float), float x, float y) {
    volatile float vx = x, vy = y;
    fprintf(out, "%08x %08x %08x\n", b(vx), b(vy), b(fn(vx, vy)));
}

// 单参数函数：特殊值 + 全位空间等距 1024 点 + 1024 个随机位模式 + 每个函数自己的关键区间。
static void common_unary(FILE *out, unary fn) {
    for (size_t i = 0; i < NSPECIALS; i++) {
        put1(out, fn, f(SPECIALS[i]));
    }
    for (uint32_t i = 0; i < 1024; i++) {
        put1(out, fn, f(i * 0x400000u + 0x1234u * i + 7u));
    }
    for (int i = 0; i < 1024; i++) {
        put1(out, fn, f(next()));
    }
}

// 在 v 两侧各取 n 个相邻的单精度数（含 v）。
static void around(FILE *out, unary fn, float v, int n) {
    uint32_t bits = b(v);
    for (int k = -n; k <= n; k++) {
        put1(out, fn, f(bits + (uint32_t)k));
    }
}

static void gen_sincos(FILE *out, unary fn) {
    common_unary(out, fn);
    // reduce_fast（|x| < 120）与 reduce_large 的分界、π/4 的分界、小角度 2^-12 / 2^-26 的分界。
    float edges[] = {120.0f, -120.0f, 0x1p-12f, 0x1p-26f, -0x1p-12f, f(0x3f490fdb), f(0x3fc90fdb),
                     f(0x40490fdb), f(0x40c90fdb), 0x1p23f, 0x1p30f};
    for (size_t i = 0; i < sizeof edges / sizeof edges[0]; i++) {
        around(out, fn, edges[i], 8);
    }
    // π/2 的整数倍附近（余数最小的地方最难）。
    for (int k = 1; k <= 60; k++) {
        around(out, fn, (float)(k * 1.5707963267948966), 2);
    }
    for (int i = 0; i < 400; i++) {
        put1(out, fn, uniform(-130.0f, 130.0f));
    }
    for (int i = 0; i < 200; i++) {
        put1(out, fn, uniform(-1e7f, 1e7f));
    }
}

static void gen_expf(FILE *out) {
    common_unary(out, expf);
    // 上溢 / 下溢阈值（0x42b17217 = log(0x1p128)，0xc2cff1b4 = log(0x1p-150)）、88 的 abstop 分界、
    // 次正规结果区间的起点 log(0x1p-126)。
    uint32_t edges[] = {0x42b17217, 0xc2cff1b4, 0x42b00000, 0xc2b00000, 0xc2aeac50, 0x42b17218};
    for (size_t i = 0; i < sizeof edges / sizeof edges[0]; i++) {
        around(out, expf, f(edges[i]), 16);
    }
    for (int i = 0; i < 1200; i++) {
        put1(out, expf, uniform(-104.0f, 89.0f));
    }
    for (int i = 0; i < 300; i++) {
        put1(out, expf, uniform(-1.0f, 1.0f));
    }
}

static void gen_log2f(FILE *out) {
    common_unary(out, log2f);
    // 1 附近（结果接近 0，相对误差最难）与表的分界 OFF = 0x3f330000、次正规数。
    around(out, log2f, 1.0f, 64);
    around(out, log2f, f(0x3f330000), 8);
    for (int i = 0; i < 1000; i++) {
        put1(out, log2f, f(next() & 0x7fffffff));
    }
    for (int i = 0; i < 300; i++) {
        put1(out, log2f, f(next() & 0x007fffff));
    }
    for (int i = 0; i < 300; i++) {
        put1(out, log2f, uniform(0.5f, 2.0f));
    }
}

static void gen_unary_cr(FILE *out, unary fn, float lo, float hi) {
    common_unary(out, fn);
    for (int i = 0; i < 1500; i++) {
        put1(out, fn, uniform(lo, hi));
    }
}

// powf：特殊值两两组合、常见区间、负底数配整数指数、上溢 / 下溢的 ylogx 边界。
static void gen_powf(FILE *out) {
    for (size_t i = 0; i < NSPECIALS; i++) {
        for (size_t j = 0; j < NSPECIALS; j++) {
            put2(out, powf, f(SPECIALS[i]), f(SPECIALS[j]));
        }
    }
    for (int i = 0; i < 1500; i++) {
        put2(out, powf, uniform(0.0f, 4.0f), uniform(-30.0f, 30.0f));
    }
    for (int i = 0; i < 1000; i++) {
        put2(out, powf, f(next()), f(next()));
    }
    // 2.4 / 1/2.4（sRGB 传递函数）这类常用指数。
    for (int i = 0; i < 500; i++) {
        put2(out, powf, uniform(0.0f, 1.0f), i % 2 ? 2.4f : 1.0f / 2.4f);
    }
    // 负底数：奇 / 偶整数指数与非整数指数。
    for (int i = 0; i < 600; i++) {
        float y = (float)((int)(next() % 81) - 40);
        if (i % 3 == 2) {
            y += 0.5f;
        }
        put2(out, powf, -uniform(0.0f, 8.0f), y);
    }
    // 大整数指数（checkint 的 e > 0x7f + 23 分支）与 x 接近 1 的大指数。
    for (int i = 0; i < 300; i++) {
        put2(out, powf, -uniform(0.99f, 1.01f), uniform(1e7f, 1e9f));
    }
    // ylogx 落在上溢 / 下溢边界附近：取 y ≈ t / log2(x) 两侧的相邻单精度数，
    // t ∈ {128, -126, -149, -150}。上溢边界一侧覆盖 (0x1.fffffffa3aae2p+6, 0x1.fffffffd1d571p+6]
    // 这一窗口（|x^y| 在 0x1.fffffep127 与 0x1.ffffffp127 之间），正负结果都要。
    const double targets[] = {128.0, -126.0, -149.0, -150.0};
    for (size_t t = 0; t < 4; t++) {
        int kept = 0, window = 0;
        for (int tries = 0; tries < 200000 && kept < 600; tries++) {
            float x = f(0x3f800001u + next() % (0x7f7fffffu - 0x3f800001u));
            if (tries % 2) {
                x = uniform(1.0001f, 4.0f);
            }
            float y0 = (float)(targets[t] / log2((double)x));
            for (int k = -3; k <= 3; k++) {
                float y = f(b(y0) + (uint32_t)k);
                double ylogx = (double)y * log2((double)x);
                if (fabs(ylogx - targets[t]) > 1e-6) {
                    continue;
                }
                int in_window = t == 0 && ylogx > 0x1.fffffffa3aae2p+6 && ylogx <= 0x1.fffffffd1d571p+6;
                if (!in_window && kept - window >= 300) {
                    continue;
                }
                window += in_window;
                kept++;
                put2(out, powf, x, y);
                // 负底数配奇整数指数得到负的结果（只有 y 恰为整数时）。
                if (y == (float)(int64_t)y) {
                    put2(out, powf, -x, y);
                }
                // x < 1 与 1/x 配 -y：ylogx 不变，log2_inline 走不同的表项。
                put2(out, powf, 1.0f / x, -y);
            }
        }
        fprintf(stderr, "powf target %g: %d samples, %d in overflow window\n", targets[t], kept, window);
    }
}

static void gen_atan2f(FILE *out) {
    for (size_t i = 0; i < NSPECIALS; i++) {
        for (size_t j = 0; j < NSPECIALS; j++) {
            put2(out, atan2f, f(SPECIALS[i]), f(SPECIALS[j]));
        }
    }
    for (int i = 0; i < 1500; i++) {
        put2(out, atan2f, uniform(-10.0f, 10.0f), uniform(-10.0f, 10.0f));
    }
    for (int i = 0; i < 1000; i++) {
        put2(out, atan2f, f(next()), f(next()));
    }
}

int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : ".";
    FILE *out;
    if (!(out = open_out(dir, "powf"))) return 1;
    gen_powf(out);
    fclose(out);
    if (!(out = open_out(dir, "sinf"))) return 1;
    gen_sincos(out, sinf);
    fclose(out);
    if (!(out = open_out(dir, "cosf"))) return 1;
    gen_sincos(out, cosf);
    fclose(out);
    if (!(out = open_out(dir, "expf"))) return 1;
    gen_expf(out);
    fclose(out);
    if (!(out = open_out(dir, "log2f"))) return 1;
    gen_log2f(out);
    fclose(out);
    if (!(out = open_out(dir, "acosf"))) return 1;
    gen_unary_cr(out, acosf, -1.0f, 1.0f);
    fclose(out);
    if (!(out = open_out(dir, "cbrtf"))) return 1;
    gen_unary_cr(out, cbrtf, -1e6f, 1e6f);
    fclose(out);
    if (!(out = open_out(dir, "atan2f"))) return 1;
    gen_atan2f(out);
    fclose(out);
    return 0;
}
