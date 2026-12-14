// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

// Based on https://github.com/Lokathor/wide (Zlib)

use bytemuck::cast;

#[cfg(all(not(feature = "std"), feature = "no-std-float"))]
use tiny_skia_path::NoStdFloat;

use super::i32x4;

use super::FasterMinMax;

#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct f32x4([f32; 4]);

unsafe impl bytemuck::Zeroable for f32x4 {}
unsafe impl bytemuck::Pod for f32x4 {}

impl Default for f32x4 {
    fn default() -> Self {
        Self::splat(0.0)
    }
}

impl f32x4 {
    pub fn splat(n: f32) -> Self {
        Self::from([n, n, n, n])
    }

    pub fn floor(self) -> Self {
        let roundtrip: f32x4 = cast(self.trunc_int().to_f32x4());
        roundtrip - roundtrip.cmp_gt(self).blend(f32x4::splat(1.0), f32x4::default())
    }

    pub fn abs(self) -> Self {
        let non_sign_bits = f32x4::splat(f32::from_bits(i32::MAX as u32));
        self & non_sign_bits
    }

    pub fn max(self, rhs: Self) -> Self {
        // These technically don't have the same semantics for NaN and 0, but it
        // doesn't seem to matter as Skia does it the same way.
        Self([
            self.0[0].faster_max(rhs.0[0]),
            self.0[1].faster_max(rhs.0[1]),
            self.0[2].faster_max(rhs.0[2]),
            self.0[3].faster_max(rhs.0[3]),
        ])
    }

    pub fn min(self, rhs: Self) -> Self {
        // These technically don't have the same semantics for NaN and 0, but it
        // doesn't seem to matter as Skia does it the same way.
        Self([
            self.0[0].faster_min(rhs.0[0]),
            self.0[1].faster_min(rhs.0[1]),
            self.0[2].faster_min(rhs.0[2]),
            self.0[3].faster_min(rhs.0[3]),
        ])
    }

    pub fn cmp_eq(self, rhs: Self) -> Self {
        Self([
            if self.0[0] == rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] == rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] == rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] == rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    pub fn cmp_ne(self, rhs: Self) -> Self {
        Self([
            if self.0[0] != rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] != rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] != rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] != rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    pub fn cmp_ge(self, rhs: Self) -> Self {
        Self([
            if self.0[0] >= rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] >= rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] >= rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] >= rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    pub fn cmp_gt(self, rhs: Self) -> Self {
        Self([
            if self.0[0] > rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] > rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] > rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] > rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    pub fn cmp_le(self, rhs: Self) -> Self {
        Self([
            if self.0[0] <= rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] <= rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] <= rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] <= rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    pub fn cmp_lt(self, rhs: Self) -> Self {
        Self([
            if self.0[0] < rhs.0[0] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[1] < rhs.0[1] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[2] < rhs.0[2] { f32::from_bits(u32::MAX) } else { 0.0 },
            if self.0[3] < rhs.0[3] { f32::from_bits(u32::MAX) } else { 0.0 },
        ])
    }

    #[inline]
    pub fn blend(self, t: Self, f: Self) -> Self {
        super::generic_bit_blend(self, t, f)
    }

    pub fn round(self) -> Self {
        use super::u32x4;

        let to_int = f32x4::splat(1.0 / f32::EPSILON);
        let u: u32x4 = cast(self);
        let e: i32x4 = cast(u.shr::<23>() & u32x4::splat(0xff));
        let mut y: f32x4;

        let no_op_magic = i32x4::splat(0x7f + 23);
        let no_op_mask: f32x4 = cast(e.cmp_gt(no_op_magic) | e.cmp_eq(no_op_magic));
        let no_op_val: f32x4 = self;

        let zero_magic = i32x4::splat(0x7f - 1);
        let zero_mask: f32x4 = cast(e.cmp_lt(zero_magic));
        let zero_val: f32x4 = self * f32x4::splat(0.0);

        let neg_bit: f32x4 = cast(cast::<u32x4, i32x4>(u).cmp_lt(i32x4::default()));
        let x: f32x4 = neg_bit.blend(-self, self);
        y = x + to_int - to_int - x;
        y = y.cmp_gt(f32x4::splat(0.5)).blend(
            y + x - f32x4::splat(-1.0),
            y.cmp_lt(f32x4::splat(-0.5)).blend(y + x + f32x4::splat(1.0), y + x),
        );
        y = neg_bit.blend(-y, y);

        no_op_mask.blend(no_op_val, zero_mask.blend(zero_val, y))
    }

    pub fn round_int(self) -> i32x4 {
        // These technically don't have the same semantics for NaN and out of
        // range values, but it doesn't seem to matter as Skia does it the same
        // way.
        let rounded: [f32; 4] = cast(self.round());
        cast([
            rounded[0] as i32,
            rounded[1] as i32,
            rounded[2] as i32,
            rounded[3] as i32,
        ])
    }

    pub fn trunc_int(self) -> i32x4 {
        // These technically don't have the same semantics for NaN and out of
        // range values, but it doesn't seem to matter as Skia does it the same
        // way.
        cast([
            self.0[0] as i32,
            self.0[1] as i32,
            self.0[2] as i32,
            self.0[3] as i32,
        ])
    }

    pub fn recip_fast(self) -> Self {
        Self::from([
            1.0 / self.0[0],
            1.0 / self.0[1],
            1.0 / self.0[2],
            1.0 / self.0[3],
        ])
    }

    pub fn recip_sqrt(self) -> Self {
        Self::from([
            1.0 / self.0[0].sqrt(),
            1.0 / self.0[1].sqrt(),
            1.0 / self.0[2].sqrt(),
            1.0 / self.0[3].sqrt(),
        ])
    }

    pub fn sqrt(self) -> Self {
        Self::from([
            self.0[0].sqrt(),
            self.0[1].sqrt(),
            self.0[2].sqrt(),
            self.0[3].sqrt(),
        ])
    }
}

impl From<[f32; 4]> for f32x4 {
    fn from(v: [f32; 4]) -> Self {
        cast(v)
    }
}

impl From<f32x4> for [f32; 4] {
    fn from(v: f32x4) -> Self {
        cast(v)
    }
}

impl core::ops::Add for f32x4 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
        ])
    }
}

impl core::ops::AddAssign for f32x4 {
    fn add_assign(&mut self, rhs: f32x4) {
        *self = *self + rhs;
    }
}

impl core::ops::Sub for f32x4 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] - rhs.0[0],
            self.0[1] - rhs.0[1],
            self.0[2] - rhs.0[2],
            self.0[3] - rhs.0[3],
        ])
    }
}

impl core::ops::Mul for f32x4 {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] * rhs.0[0],
            self.0[1] * rhs.0[1],
            self.0[2] * rhs.0[2],
            self.0[3] * rhs.0[3],
        ])
    }
}

impl core::ops::MulAssign for f32x4 {
    fn mul_assign(&mut self, rhs: f32x4) {
        *self = *self * rhs;
    }
}

impl core::ops::Div for f32x4 {
    type Output = Self;

    fn div(self, rhs: Self) -> Self::Output {
        Self([
            self.0[0] / rhs.0[0],
            self.0[1] / rhs.0[1],
            self.0[2] / rhs.0[2],
            self.0[3] / rhs.0[3],
        ])
    }
}

impl core::ops::BitAnd for f32x4 {
    type Output = Self;

    #[inline(always)]
    fn bitand(self, rhs: Self) -> Self::Output {
        Self([
            f32::from_bits(self.0[0].to_bits() & rhs.0[0].to_bits()),
            f32::from_bits(self.0[1].to_bits() & rhs.0[1].to_bits()),
            f32::from_bits(self.0[2].to_bits() & rhs.0[2].to_bits()),
            f32::from_bits(self.0[3].to_bits() & rhs.0[3].to_bits()),
        ])
    }
}

impl core::ops::BitOr for f32x4 {
    type Output = Self;

    #[inline(always)]
    fn bitor(self, rhs: Self) -> Self::Output {
        Self([
            f32::from_bits(self.0[0].to_bits() | rhs.0[0].to_bits()),
            f32::from_bits(self.0[1].to_bits() | rhs.0[1].to_bits()),
            f32::from_bits(self.0[2].to_bits() | rhs.0[2].to_bits()),
            f32::from_bits(self.0[3].to_bits() | rhs.0[3].to_bits()),
        ])
    }
}

impl core::ops::BitXor for f32x4 {
    type Output = Self;

    #[inline(always)]
    fn bitxor(self, rhs: Self) -> Self::Output {
        Self([
            f32::from_bits(self.0[0].to_bits() ^ rhs.0[0].to_bits()),
            f32::from_bits(self.0[1].to_bits() ^ rhs.0[1].to_bits()),
            f32::from_bits(self.0[2].to_bits() ^ rhs.0[2].to_bits()),
            f32::from_bits(self.0[3].to_bits() ^ rhs.0[3].to_bits()),
        ])
    }
}

impl core::ops::Neg for f32x4 {
    type Output = Self;

    fn neg(self) -> Self {
        Self::default() - self
    }
}

impl core::ops::Not for f32x4 {
    type Output = Self;

    fn not(self) -> Self {
        self ^ Self::splat(cast(u32::MAX))
    }
}

impl core::cmp::PartialEq for f32x4 {
    fn eq(&self, rhs: &Self) -> bool {
        self.0 == rhs.0
    }
}
