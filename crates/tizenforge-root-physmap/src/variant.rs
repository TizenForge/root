//! Kernel variants, signatures and virtual-to-physical translation.

use crate::physmem::PhysMem;

pub(crate) const KIMG_VIRT: u32 = 0xC000_8000;
pub(crate) const PAGE_OFFSET: u32 = 0xC000_0000;

pub(crate) const TASKS_OFF: u32 = 0x234;
pub(crate) const PID_OFF: u32 = 0x2e0;
pub(crate) const REAL_CRED_OFF: u32 = 0x3e4;
pub(crate) const CRED_OFF: u32 = 0x3e8;
pub(crate) const COMM_OFF: u32 = 0x3f0;
pub(crate) const CRED_UID_OFF: u32 = 4;
pub(crate) const CRED_UID_LEN: usize = 0x20;
pub(crate) const CRED_CAPS_OFF: u32 = 0x30;
pub(crate) const CAPS_LEN: usize = 0x20;
pub(crate) const EXPECTED_CAPS: [u8; CAPS_LEN] = [
    0xff, 0xff, 0xff, 0xff, 0x3f, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0x3f, 0, 0, 0, 0xff, 0xff, 0xff,
    0xff, 0x3f, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Variant {
    pub name: &'static str,
    pub s0: u32,
    pub s1: u32,
    pub s2: u32,
    pub s3: u32,
    pub init_task: u32,
    pub init_cred: u32,
    pub uep: u32,
    pub dynamic: bool,
    pub tasks_off: u32,
    pub pid_off: u32,
    pub modprobe: u32,
    pub real_cred_off: u32,
    pub cred_off: u32,
    pub comm_off: u32,
    pub flag_va: u32,
    pub va2pa_va: u32,
}

#[allow(clippy::too_many_arguments)]
const fn variant(
    name: &'static str,
    s0: u32,
    init_task: u32,
    init_cred: u32,
    uep: u32,
    tasks_off: u32,
    pid_off: u32,
    modprobe: u32,
    real_cred_off: u32,
    cred_off: u32,
    comm_off: u32,
    flag_va: u32,
    va2pa_va: u32,
) -> Variant {
    Variant {
        name,
        s0,
        s1: 0xe10f_9000,
        s2: 0xe229_901a,
        s3: 0xe319_001f,
        init_task,
        init_cred,
        uep,
        dynamic: false,
        tasks_off,
        pid_off,
        modprobe,
        real_cred_off,
        cred_off,
        comm_off,
        flag_va,
        va2pa_va,
    }
}

// 1722.0 is KantSU2E, 1722.1 is PontusM. The task and cred offsets are the same on both.
pub(crate) const VARIANTS: [Variant; 5] = [
    variant(
        "KSU2E-1722.0",
        0xeb00_4406,
        0xC086_7200,
        0xC086_CB20,
        0xC088_7244,
        TASKS_OFF,
        PID_OFF,
        0,
        REAL_CRED_OFF,
        CRED_OFF,
        COMM_OFF,
        0,
        0,
    ),
    variant(
        "PTMU-1722.1",
        0xeb00_441e,
        0xC08A_10C0,
        0xC08A_6B80,
        0xC08C_26C4,
        TASKS_OFF,
        PID_OFF,
        0xC08A_6F80,
        REAL_CRED_OFF,
        CRED_OFF,
        COMM_OFF,
        0xC089_CEDC,
        0xC08B_AFDC,
    ),
    variant(
        "NKLS-1722.1",
        0xeb00_461e,
        0xC08A_B300,
        0xC08B_0DC0,
        0,
        TASKS_OFF,
        PID_OFF,
        0xC08B_11C0,
        REAL_CRED_OFF,
        CRED_OFF,
        COMM_OFF,
        0xC08A_6EDC,
        0xC08C_5224,
    ),
    variant(
        "PTML-1740.0",
        0xeb00_43fe,
        0xC085_71C0,
        0xC085_CB20,
        0xC087_7344,
        TASKS_OFF,
        PID_OFF,
        0,
        REAL_CRED_OFF,
        CRED_OFF,
        COMM_OFF,
        0,
        0,
    ),
    variant(
        "NKLD-0090",
        0xeb00_44d6,
        0xC094_F180,
        0xC095_4E04,
        0,
        0x23c,
        0,
        0xC095_5208,
        0x3f4,
        0x3f8,
        0x400,
        0xC094_AF1C,
        0xC096_9C94,
    ),
];

pub(crate) fn sig_variant(page: &[u8]) -> Option<Variant> {
    if page.len() < 16 {
        return None;
    }
    let w0 = u32::from_le_bytes([page[0], page[1], page[2], page[3]]);
    let w1 = u32::from_le_bytes([page[4], page[5], page[6], page[7]]);
    let w2 = u32::from_le_bytes([page[8], page[9], page[10], page[11]]);
    let w3 = u32::from_le_bytes([page[12], page[13], page[14], page[15]]);
    for variant in VARIANTS {
        if w0 == variant.s0 && w1 == variant.s1 && w2 == variant.s2 && w3 == variant.s3 {
            return Some(variant);
        }
    }
    if (w0 & 0xff00_0000) == 0xeb00_0000 && (w1 != 0 || w2 != 0 || w3 != 0) {
        return Some(Variant {
            name: "DYN-1722.0",
            s0: w0,
            s1: w1,
            s2: w2,
            s3: w3,
            init_task: 0,
            init_cred: 0,
            uep: 0,
            dynamic: true,
            tasks_off: TASKS_OFF,
            pid_off: PID_OFF,
            modprobe: 0,
            real_cred_off: REAL_CRED_OFF,
            cred_off: CRED_OFF,
            comm_off: COMM_OFF,
            flag_va: 0,
            va2pa_va: 0,
        });
    }
    None
}

pub(crate) fn is_lowmem(virt: u32) -> bool {
    (PAGE_OFFSET..0xF000_0000).contains(&virt)
}

/// Virtual-to-physical translation, including the Samsung sdp_sparsemem table.
pub(crate) struct AddressMap {
    va2pa: Option<Vec<u32>>,
    mode: String,
    flag: u32,
    pub modprobe_va: u32,
}

const DEFAULT_MODPROBE_VA: u32 = 0xC08A_6F80;

impl AddressMap {
    pub(crate) fn new() -> Self {
        AddressMap {
            va2pa: None,
            mode: "linear".to_string(),
            flag: 0,
            modprobe_va: DEFAULT_MODPROBE_VA,
        }
    }

    fn reset_table(&mut self) {
        self.va2pa = None;
        self.mode = "linear".to_string();
        self.flag = 0;
    }

    pub(crate) fn phys(&self, virt: u32, delta: u32) -> u32 {
        if let Some(table) = &self.va2pa
            && virt >= PAGE_OFFSET
        {
            let index = (virt - PAGE_OFFSET) >> 22;
            if let Some(&base) = table.get(index as usize)
                && base != 0
            {
                return (virt & 0x3f_ffff) | base;
            }
        }
        virt.wrapping_sub(delta)
    }

    pub(crate) fn init_sparsemem(
        &mut self,
        mem: &mut PhysMem,
        delta: u32,
        flag_va: u32,
        table_va: u32,
    ) {
        self.reset_table();
        if flag_va == 0 || table_va == 0 {
            self.mode = "linear-noargs".to_string();
            return;
        }
        match self.init_sparsemem_inner(mem, delta, flag_va, table_va) {
            Ok(()) => {}
            Err(()) => {
                self.va2pa = None;
                self.mode = "linear-ex".to_string();
            }
        }
    }

    fn init_sparsemem_inner(
        &mut self,
        mem: &mut PhysMem,
        delta: u32,
        flag_va: u32,
        table_va: u32,
    ) -> Result<(), ()> {
        let flag = mem.read32(flag_va.wrapping_sub(delta)).map_err(|_| ())?;
        self.flag = flag;
        if flag == 0 {
            self.mode = "fallback(flag0)".to_string();
            return Ok(());
        }
        let table_phys = table_va.wrapping_sub(delta);
        let mut table = Vec::with_capacity(192);
        let mut plausible = 0;
        for index in 0..192u32 {
            let entry = mem
                .read32(table_phys.wrapping_add(index * 4))
                .map_err(|_| ())?;
            if entry != 0 && (entry & 0x3f_ffff) == 0 && entry < 0xF000_0000 {
                plausible += 1;
            }
            table.push(entry);
        }
        if plausible < 8 {
            self.va2pa = None;
            self.mode = format!("fallback(badtable:{plausible})");
            return Ok(());
        }
        self.va2pa = Some(table);
        self.mode = "table".to_string();
        Ok(())
    }

    pub(crate) fn init_sparsemem_auto(
        &mut self,
        mem: &mut PhysMem,
        base_phys: u32,
        delta: u32,
        init_task_va: u32,
    ) -> (bool, String) {
        self.reset_table();
        let mut diag = "auto=none".to_string();
        let task_phys = init_task_va.wrapping_sub(delta);
        let start = task_phys.wrapping_add(0x16000);
        let Ok(buf) = mem.read_bytes(start, 0x8000) else {
            return (false, "auto=ERR".to_string());
        };
        let first_base = base_phys & 0xffc0_0000;
        let limit = buf.len() - 192 * 4;
        let mut offset = 0;
        while offset <= limit {
            let Some(first) = read_u32(&buf, offset) else {
                break;
            };
            if first != first_base {
                offset += 4;
                continue;
            }
            let mut nonzero = 0;
            let mut zeros = 0;
            let mut ok = true;
            for index in 0..192 {
                let Some(value) = read_u32(&buf, offset + index * 4) else {
                    ok = false;
                    break;
                };
                if value == 0 {
                    zeros += 1;
                    continue;
                }
                if (value & 0x3f_ffff) != 0 || value >= 0xF000_0000 {
                    ok = false;
                    break;
                }
                nonzero += 1;
            }
            if ok && nonzero >= 32 {
                let mut table = Vec::with_capacity(192);
                for index in 0..192 {
                    table.push(read_u32(&buf, offset + index * 4).unwrap_or(0));
                }
                self.va2pa = Some(table);
                self.mode = "table-auto".to_string();
                self.flag = 1;
                diag = format!(
                    "auto=table va=0x{:08x} nz={} z={}",
                    start.wrapping_add(offset as u32).wrapping_add(delta),
                    nonzero,
                    zeros
                );
                return (true, diag);
            }
            offset += 4;
        }
        (false, diag)
    }

    pub(crate) fn mode(&self) -> &str {
        &self.mode
    }

    pub(crate) fn flag(&self) -> u32 {
        self.flag
    }

    pub(crate) fn entries(&self) -> usize {
        self.va2pa.as_ref().map_or(0, Vec::len)
    }

    pub(crate) fn entry(&self, index: usize) -> u32 {
        self.va2pa
            .as_ref()
            .and_then(|table| table.get(index).copied())
            .unwrap_or(0)
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(words: [u32; 4]) -> [u8; 16] {
        let mut bytes = [0u8; 16];
        for (index, word) in words.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn known_variants_match_the_signature() {
        let matched =
            sig_variant(&page([0xeb00_4406, 0xe10f_9000, 0xe229_901a, 0xe319_001f])).unwrap();
        assert_eq!(matched.name, "KSU2E-1722.0");
        assert_eq!(matched.init_task, 0xC086_7200);
        assert!(!matched.dynamic);
        let nkld =
            sig_variant(&page([0xeb00_44d6, 0xe10f_9000, 0xe229_901a, 0xe319_001f])).unwrap();
        assert_eq!(nkld.name, "NKLD-0090");
        assert_eq!(nkld.tasks_off, 0x23c);
        assert_eq!(nkld.pid_off, 0);
    }

    #[test]
    fn unknown_arm_jump_uses_dynamic_layout() {
        let dynamic =
            sig_variant(&page([0xeb00_4100, 0xe10f_9000, 0xe229_9000, 0xe319_0000])).unwrap();
        assert_eq!(dynamic.name, "DYN-1722.0");
        assert!(dynamic.dynamic);
        assert_eq!(dynamic.tasks_off, TASKS_OFF);
        assert!(sig_variant(&page([0xea00_4100, 1, 2, 3])).is_none());
        assert!(sig_variant(&page([0xeb00_4100, 0, 0, 0])).is_none());
    }

    #[test]
    fn lowmem_checks_the_direct_map_window() {
        assert!(is_lowmem(0xC000_0000));
        assert!(is_lowmem(0xEFFF_FFFF));
        assert!(!is_lowmem(0xBFFF_FFFF));
        assert!(!is_lowmem(0xF000_0000));
    }

    #[test]
    fn sparse_table_overrides_linear_translation() {
        let map = AddressMap {
            va2pa: Some(vec![0x4000_0000, 0x4040_0000]),
            mode: "table".to_string(),
            flag: 1,
            modprobe_va: 0,
        };
        let delta = 0xA000_8000;
        assert_eq!(map.phys(0xC000_8000, delta), 0x4000_8000);
        assert_eq!(map.phys(0xC040_0000, delta), 0x4040_0000);
        // An entry with zero keeps the linear delta.
        let linear = AddressMap {
            va2pa: Some(vec![0, 0]),
            mode: "table".to_string(),
            flag: 1,
            modprobe_va: 0,
        };
        assert_eq!(linear.phys(0xC040_0000, delta), 0x203f_8000);
        let plain = AddressMap::new();
        assert_eq!(plain.phys(0xC000_8000, delta), 0x2000_0000);
        assert_eq!(
            plain.phys(0x8000_0000, delta),
            0x8000_0000u32.wrapping_sub(delta)
        );
    }
}
