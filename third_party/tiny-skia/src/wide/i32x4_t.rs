// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

// Based on https://github.com/Lokathor/wide (Zlib)

use bytemuck::cast;

use super::f32x4;

#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct i32x4([i32; 4]);

unsafe impl bytemuck::Zeroable for i32x4 {}
unsafe impl bytemuck::Pod for i32x4 {}

impl Default for i32x4 {
    fn default() -> Self {
        Self::splat(0)
    }
}

impl i32x4 {
    pub fn splat(n: i32) -> Self {
        cast([n, n, n, n])
    }

    pub fn blend(self, t: Self, f: Self) -> Self {
        super::generic_bit_blend(self, t, f)
    }

    pub fn cmp_eq(self, rhs: Self) -> Self {
        Self([
            if self.0[0] == rhs.0[0] { -1 } else { 0 },
            if self.0[1] == rhs.0[1] { -1 } else { 0 },
            if self.0[2] == rhs.0[2] { -1 } else { 0 },
            if self.0[3] == rhs.0[3] { -1 } else { 0 },
        ])
    }

    pub fn cmp_gt(self, rhs: Self) -> Self {
        Self([
            if self.0[0] > rhs.0[0] { -1 } else { 0 },
            if self.0[1] > rhs.0[1] { -1 } else { 0 },
            if self.0[2] > rhs.0[2] { -1 } else { 0 },
            if self.0[3] > rhs.0[3] { -1 } else { 0 },
        ])
    }

    pub fn cmp_lt(self, rhs: Self) -> Self {
        Self([
            if self.0[0] < rhs.0[0] { -1 } else { 0 },
            if self.0[1] < rhs.0[1] { -1 } else { 0 },
            if self.0[2] < rhs.0[2] { -1 } else { 0 },
            if self.0[3] < rhs.0[3] { -1 } else { 0 },
        ])
    }

    pub fn to_f32x4(self) -> f32x4 {
        let arr: [i32; 4] = cast(self);
        cast([
            arr[0] as f32,
            arr[1] as f32,
            arr[2] as f32,
            arr[3] as f32,
        ])
    }

    pub fn to_f32x4_bitcast(self) -> f32x4 {
        bytemuck::cast(self)
    }
}

impl From<[i32; 4]> for i32x4 {
    fn from(v: [i32; 4]) -> Self {
        cast(v)
    }
}

impl From<i32x4> for [i32; 4] {
    fn from(v: i32x4) -> Self {
        cast(v)
    }
}

impl core::ops::Add for i32x4 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0].wrapping_add(rhs.0[0]),
            self.0[1].wrapping_add(rhs.0[1]),
            self.0[2].wrapping_add(rhs.0[2]),
            self.0[3].wrapping_add(rhs.0[3]),
        ])
    }
}

impl core::ops::BitAnd for i32x4 {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] & rhs.0[0],
            self.0[1] & rhs.0[1],
            self.0[2] & rhs.0[2],
            self.0[3] & rhs.0[3],
        ])
    }
}

impl core::ops::Mul for i32x4 {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self::Output {
        // Cast is required, since we have to use scalar multiplication on SSE2.
        let a: [i32; 4] = cast(self);
        let b: [i32; 4] = cast(rhs);
        Self(cast([
            a[0].wrapping_mul(b[0]),
            a[1].wrapping_mul(b[1]),
            a[2].wrapping_mul(b[2]),
            a[3].wrapping_mul(b[3]),
        ]))
    }
}

impl core::ops::BitOr for i32x4 {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] | rhs.0[0],
            self.0[1] | rhs.0[1],
            self.0[2] | rhs.0[2],
            self.0[3] | rhs.0[3],
        ])
    }
}

impl core::ops::BitXor for i32x4 {
    type Output = Self;

    #[inline]
    fn bitxor(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] ^ rhs.0[0],
            self.0[1] ^ rhs.0[1],
            self.0[2] ^ rhs.0[2],
            self.0[3] ^ rhs.0[3],
        ])
    }
}
