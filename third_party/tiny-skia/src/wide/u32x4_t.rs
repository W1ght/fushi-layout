// Copyright 2020 Yevhenii Reizner
//
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

// Based on https://github.com/Lokathor/wide (Zlib)

#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct u32x4([u32; 4]);

unsafe impl bytemuck::Zeroable for u32x4 {}
unsafe impl bytemuck::Pod for u32x4 {}

impl Default for u32x4 {
    fn default() -> Self {
        Self::splat(0)
    }
}

impl u32x4 {
    pub fn splat(n: u32) -> Self {
        bytemuck::cast([n, n, n, n])
    }

    // unused when AVX is available
    pub fn cmp_eq(self, rhs: Self) -> Self {
        Self([
            if self.0[0] == rhs.0[0] { u32::MAX } else { 0 },
            if self.0[1] == rhs.0[1] { u32::MAX } else { 0 },
            if self.0[2] == rhs.0[2] { u32::MAX } else { 0 },
            if self.0[3] == rhs.0[3] { u32::MAX } else { 0 },
        ])
    }

    // unused when AVX is available
    pub fn shl<const RHS: i32>(self) -> Self {
        let u = RHS as u64;
        Self([
            self.0[0] << u,
            self.0[1] << u,
            self.0[2] << u,
            self.0[3] << u,
        ])
    }

    // unused when AVX is available
    pub fn shr<const RHS: i32>(self) -> Self {
        let u = RHS as u64;
        Self([
            self.0[0] >> u,
            self.0[1] >> u,
            self.0[2] >> u,
            self.0[3] >> u,
        ])
    }
}

impl core::ops::Not for u32x4 {
    type Output = Self;

    fn not(self) -> Self {
        Self([
            !self.0[0],
            !self.0[1],
            !self.0[2],
            !self.0[3],
        ])
    }
}

impl core::ops::Add for u32x4 {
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

impl core::ops::BitAnd for u32x4 {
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
