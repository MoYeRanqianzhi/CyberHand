//! Installation-only x86-64 psABI level detector. Build for the baseline so
//! even a machine that cannot execute the optimized programs can choose one.
use std::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};

// CPUID.01H:ECX in bit order. Each level includes all preceding levels.
// v2: SSE3, SSSE3, CX16, SSE4.1, SSE4.2, POPCNT.
const V2: u32 = 1 | 1 << 9 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 23;
// v3: FMA, MOVBE, XSAVE, OSXSAVE, AVX, F16C.
const XSAVE: u32 = 1 << 26 | 1 << 27;
const V3: u32 = 1 << 12 | 1 << 22 | XSAVE | 1 << 28 | 1 << 29;
// CPUID.07H.0:EBX. BMI1, AVX2, BMI2 and the five required AVX-512 subsets.
const V3_EXT: u32 = 1 << 3 | 1 << 5 | 1 << 8;
const V4: u32 = 1 << 16 | 1 << 17 | 1 << 28 | 1 << 30 | 1 << 31;

fn level(features: u32, extended: u32, structured: u32, xcr0: u64) -> u8 {
    // CPUID.80000001H:ECX also supplies LAHF/SAHF in long mode and LZCNT.
    if features & V2 != V2 || extended & 1 == 0 {
        return 1;
    }
    // XCR0 must enable saving XMM and YMM state, plus opmask and the
    // upper ZMM registers for AVX-512. A hypervisor may mask any subset.
    if features & V3 != V3
        || extended & (1 << 5) == 0
        || structured & V3_EXT != V3_EXT
        || xcr0 & 0x06 != 0x06
    {
        return 2;
    }
    if structured & V4 == V4 && xcr0 & 0xe0 == 0xe0 {
        return 4;
    }
    3
}

fn main() {
    let features = __cpuid(1).ecx;
    let extended = if __cpuid(0x8000_0000).eax >= 0x8000_0001 {
        __cpuid(0x8000_0001).ecx
    } else {
        0
    };
    let structured = if __cpuid(0).eax >= 7 {
        __cpuid_count(7, 0).ebx
    } else {
        0
    };
    let xcr0 = if features & XSAVE == XSAVE {
        // SAFETY: the CPU supports XSAVE and the OS enabled XGETBV.
        unsafe { _xgetbv(0) }
    } else {
        0
    };
    println!("v{}", level(features, extended, structured, xcr0));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_required_feature_limits_the_level() {
        let all = V2 | V3;
        let extra = V3_EXT | V4;
        assert_eq!(level(all, 0x21, extra, 0xe6), 4);
        assert_eq!(level(all, 0x20, extra, 0xe6), 1);
        assert_eq!(level(all, 0x01, extra, 0xe6), 2);
        for bit in 0..32 {
            let mask = 1 << bit;
            if all & mask != 0 {
                let limit = if V2 & mask != 0 { 1 } else { 2 };
                assert_eq!(level(all ^ mask, 0x21, extra, 0xe6), limit);
            }
            if extra & mask != 0 {
                let limit = if V3_EXT & mask != 0 { 2 } else { 3 };
                assert_eq!(level(all, 0x21, extra ^ mask, 0xe6), limit);
            }
        }
        for bit in [1, 2, 5, 6, 7] {
            let limit = if bit < 5 { 2 } else { 3 };
            assert_eq!(level(all, 0x21, extra, 0xe6 ^ (1 << bit)), limit);
        }
    }
}
