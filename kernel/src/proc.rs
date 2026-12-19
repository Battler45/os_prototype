use crate::cap::{build_service_cspace, CSpace};
use crate::{elf_loader, sched};
use alloc::string::String;
use alloc::vec::Vec;
use common::PHYS_MEM_OFFSET;
use spin::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcState {
    Running,
    Crashed,
    Exited,
}

pub struct Process {
    pub pid: usize,
    pub name: String,
    pub state: ProcState,
    pub restarts: usize,
    pub cspace: CSpace,
    pub pml4_phys: u64,
}

pub struct ProcessManager {
    pub procs: Vec<Process>,
    pub next_pid: usize,
    pub initrd_phys: u64,
    pub initrd_len: usize,
}

impl ProcessManager {
    pub const fn new() -> Self {
        Self {
            procs: Vec::new(),
            next_pid: 1,
            initrd_phys: 0,
            initrd_len: 0,
        }
    }

    pub fn set_initrd(&mut self, phys: u64, len: usize) {
        self.initrd_phys = phys;
        self.initrd_len = len;
    }

    pub fn spawn(&mut self, name: &str) -> Option<usize> {
        if self.initrd_phys == 0 || self.initrd_len == 0 {
            return None;
        }
        let tar_slice = unsafe {
            core::slice::from_raw_parts((self.initrd_phys + PHYS_MEM_OFFSET) as *const u8, self.initrd_len)
        };
        let elf_bytes = elf_loader::find_in_tar(tar_slice, name)?;
        let (pml4_phys, entry_rip, user_rsp) = unsafe {
            elf_loader::load_user_elf_isolated(elf_bytes, PHYS_MEM_OFFSET)?
        };

        let pid = self.next_pid;
        self.next_pid += 1;

        self.procs.push(Process {
            pid,
            name: String::from(name),
            state: ProcState::Running,
            restarts: 0,
            cspace: build_service_cspace(name),
            pml4_phys,
        });

        sched::SCHEDULER.lock().spawn_user_thread(
            pid,
            pml4_phys,
            entry_rip,
            user_rsp,
        );
        Some(pid)
    }

    pub fn respawn(&mut self, pid: usize) -> bool {
        let Some(idx) = self.procs.iter().position(|p| p.pid == pid) else {
            return false;
        };
        let name = self.procs[idx].name.clone();
        if self.initrd_phys == 0 || self.initrd_len == 0 {
            return false;
        }
        let tar_slice = unsafe {
            core::slice::from_raw_parts((self.initrd_phys + PHYS_MEM_OFFSET) as *const u8, self.initrd_len)
        };
        let Some(elf_bytes) = elf_loader::find_in_tar(tar_slice, &name) else {
            return false;
        };
        let Some((pml4_phys, entry_rip, user_rsp)) = (unsafe {
            elf_loader::load_user_elf_isolated(elf_bytes, PHYS_MEM_OFFSET)
        }) else {
            return false;
        };

        let old_pml4 = self.procs[idx].pml4_phys;
        if old_pml4 != 0 {
            unsafe {
                elf_loader::free_user_address_space(old_pml4, PHYS_MEM_OFFSET);
            }
        }

        self.procs[idx].pml4_phys = pml4_phys;
        self.procs[idx].state = ProcState::Running;
        self.procs[idx].restarts += 1;
        // Выдаём перезапущенному процессу новую чистую таблицу мандатов
        self.procs[idx].cspace = build_service_cspace(&name);

        sched::SCHEDULER.lock().spawn_user_thread(
            pid,
            pml4_phys,
            entry_rip,
            user_rsp,
        );
        true
    }
}

pub static PROC_MGR: Mutex<ProcessManager> = Mutex::new(ProcessManager::new());
