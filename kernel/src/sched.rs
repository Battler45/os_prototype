use crate::gdt;
use alloc::vec::Vec;
use common::IpcMessage;
use core::arch::{asm, naked_asm};
use spin::Mutex;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::PhysFrame;
use x86_64::PhysAddr;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct TaskContext {
    pub rsp: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Ready,
    Blocked,
    Dead,
}

pub struct Thread {
    pub pid: usize,
    pub pml4_phys: u64,
    pub entry_rip: u64,
    pub user_rsp: u64,
    pub kernel_stack_top: u64,
    pub context: TaskContext,
    pub state: ThreadState,
    pub ipc_msg: IpcMessage,
    _kernel_stack: Vec<u8>,
}

pub struct Scheduler {
    pub threads: Vec<Thread>,
    pub current: usize,
}

extern "C" fn user_thread_trampoline() -> ! {
    let (rip, rsp, pml4, kstack_top) = {
        let sched = SCHEDULER.lock();
        let t = &sched.threads[sched.current];
        (t.entry_rip, t.user_rsp, t.pml4_phys, t.kernel_stack_top)
    };

    unsafe {
        gdt::set_ring0_stack(kstack_top);
        if pml4 != 0 {
            let frame = PhysFrame::containing_address(PhysAddr::new(pml4));
            Cr3::write(frame, Cr3Flags::empty());
        }
        enter_usermode(rip, rsp);
    }
}

impl Scheduler {
    pub const fn new() -> Self {
        Self {
            threads: Vec::new(),
            current: 0,
        }
    }

    pub fn init_bootstrap_thread(&mut self) {
        if self.threads.is_empty() {
            let (pml4, _) = Cr3::read();
            self.threads.push(Thread {
                pid: 0,
                pml4_phys: pml4.start_address().as_u64(),
                entry_rip: 0,
                user_rsp: 0,
                kernel_stack_top: 0,
                context: TaskContext { rsp: 0 },
                state: ThreadState::Ready,
                ipc_msg: IpcMessage::default(),
                _kernel_stack: Vec::new(),
            });
        }
    }

    pub fn spawn_user_thread(&mut self, pid: usize, pml4_phys: u64, entry_rip: u64, user_rsp: u64) {
        const STACK_SIZE: usize = 32 * 1024;
        let mut stack = alloc::vec![0u8; STACK_SIZE];
        let stack_top = stack.as_mut_ptr() as u64 + STACK_SIZE as u64;

        let mut sp = stack_top as *mut u64;
        unsafe {
            sp = sp.sub(1);
            sp.write(user_thread_trampoline as *const () as u64);
            for _ in 0..6 {
                sp = sp.sub(1);
                sp.write(0);
            }
        }

        self.threads.push(Thread {
            pid,
            pml4_phys,
            entry_rip,
            user_rsp,
            kernel_stack_top: stack_top,
            context: TaskContext { rsp: sp as u64 },
            state: ThreadState::Ready,
            ipc_msg: IpcMessage::default(),
            _kernel_stack: stack,
        });
    }

    pub fn current_pid(&self) -> usize {
        self.threads.get(self.current).map(|t| t.pid).unwrap_or(0)
    }

    pub fn mark_pid_dead(&mut self, pid: usize) {
        for t in &mut self.threads {
            if t.pid == pid {
                t.state = ThreadState::Dead;
            }
        }
    }

    pub fn schedule_next(&mut self) -> Option<(*mut TaskContext, *const TaskContext, u64, u64)> {
        if self.threads.len() < 2 {
            return None;
        }
        let prev = self.current;
        let mut next = (prev + 1) % self.threads.len();
        let mut checked = 0;
        while self.threads[next].state != ThreadState::Ready && checked < self.threads.len() {
            next = (next + 1) % self.threads.len();
            checked += 1;
        }
        if prev == next || self.threads[next].state != ThreadState::Ready {
            return None;
        }
        self.current = next;
        let next_pml4 = self.threads[next].pml4_phys;
        let next_kstack = self.threads[next].kernel_stack_top;
        let prev_ptr = &mut self.threads[prev].context as *mut TaskContext;
        let next_ptr = &self.threads[next].context as *const TaskContext;
        Some((prev_ptr, next_ptr, next_pml4, next_kstack))
    }

    /// Прямое переключение на конкретный поток (Fast-Path для синхронного IPC)
    pub fn switch_direct(&mut self, target_idx: usize) -> Option<(*mut TaskContext, *const TaskContext, u64, u64)> {
        if target_idx >= self.threads.len() || self.threads[target_idx].state != ThreadState::Ready {
            return self.schedule_next();
        }
        let prev = self.current;
        if prev == target_idx {
            return None;
        }
        self.current = target_idx;
        let next_pml4 = self.threads[target_idx].pml4_phys;
        let next_kstack = self.threads[target_idx].kernel_stack_top;
        let prev_ptr = &mut self.threads[prev].context as *mut TaskContext;
        let next_ptr = &self.threads[target_idx].context as *const TaskContext;
        Some((prev_ptr, next_ptr, next_pml4, next_kstack))
    }
}

pub static SCHEDULER: Mutex<Scheduler> = Mutex::new(Scheduler::new());

/// Переводит текущий поток в состояние Blocked и мгновенно переключает контекст на target_idx (или следующий Ready)
pub unsafe fn block_and_switch(target_idx: Option<usize>) {
    let quad = {
        let mut sched = SCHEDULER.lock();
        let cur = sched.current;
        sched.threads[cur].state = ThreadState::Blocked;
        match target_idx {
            Some(idx) => sched.switch_direct(idx),
            None => sched.schedule_next(),
        }
    };


    if let Some((prev, next, next_pml4, next_kstack)) = quad {
        if next_kstack != 0 {
            gdt::set_ring0_stack(next_kstack);
        }
        if next_pml4 != 0 {
            let (curr_pml4, _) = Cr3::read();
            if curr_pml4.start_address().as_u64() != next_pml4 {
                Cr3::write(
                    PhysFrame::containing_address(PhysAddr::new(next_pml4)),
                    Cr3Flags::empty(),
                );
            }
        }
        switch_context(prev, next);
    }
}

#[unsafe(naked)]
pub unsafe extern "C" fn switch_context(prev: *mut TaskContext, next: *const TaskContext) {
    naked_asm!(
        "push rbx",
        "push rbp",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, [rsi]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbp",
        "pop rbx",
        "ret",
    );
}

pub unsafe fn enter_usermode(user_rip: u64, user_rsp: u64) -> ! {
    let selectors = &gdt::GDT.get().unwrap().1;
    let user_cs = selectors.user_code_selector.0 as u64;
    let user_ds = selectors.user_data_selector.0 as u64;

    asm!(
        "cli",
        "mov ds, {ds:x}",
        "mov es, {ds:x}",
        "push {ds}",
        "push {rsp}",
        "push 0x202",
        "push {cs}",
        "push {rip}",
        "iretq",
        ds = in(reg) user_ds,
        rsp = in(reg) user_rsp,
        cs = in(reg) user_cs,
        rip = in(reg) user_rip,
        options(noreturn)
    );
}
