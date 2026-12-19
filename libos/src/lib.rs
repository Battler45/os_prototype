#![no_std]

pub use common::*;
use core::arch::asm;
use core::fmt::{self, Write};

#[inline(always)]
pub unsafe fn syscall4(num: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    let ret: u64;
    asm!(
        "syscall",
        inlateout("rax") num => ret,
        inlateout("rdi") a1 => _,
        inlateout("rsi") a2 => _,
        inlateout("rdx") a3 => _,
        inlateout("r10") a4 => _,
        lateout("rcx") _,
        lateout("r8") _,
        lateout("r9") _,
        lateout("r11") _,
        options(nostack)
    );
    ret
}

pub fn log_str(s: &str) {
    unsafe {
        syscall4(SYS_LOG, s.as_ptr() as u64, s.len() as u64, 0, 0);
    }
}

pub fn sys_yield() {
    unsafe {
        syscall4(SYS_YIELD, 0, 0, 0, 0);
    }
}

pub fn spawn(name: &str) -> u64 {
    unsafe { syscall4(SYS_SPAWN, name.as_ptr() as u64, name.len() as u64, 0, 0) }
}

pub fn wait_crash() -> u64 {
    unsafe { syscall4(SYS_WAIT_CRASH, 0, 0, 0, 0) }
}

pub fn io_in8(port: u16) -> u8 {
    unsafe { syscall4(SYS_IO_IN8, port as u64, 0, 0, 0) as u8 }
}

pub fn io_out8(port: u16, val: u8) {
    unsafe {
        syscall4(SYS_IO_OUT8, port as u64, val as u64, 0, 0);
    }
}

pub fn map_initrd(virt_addr: u64) -> usize {
    unsafe { syscall4(SYS_GET_INITRD, virt_addr, 0, 0, 0) as usize }
}

pub fn kbd_push(ch: u8) {
    unsafe {
        syscall4(SYS_KBD_PUSH, ch as u64, 0, 0, 0);
    }
}

pub fn kbd_pop() -> Option<u8> {
    let v = unsafe { syscall4(SYS_KBD_POP, 0, 0, 0, 0) };
    if v == 0 { None } else { Some(v as u8) }
}

pub fn get_procs(buf: &mut [u8]) -> usize {
    unsafe { syscall4(SYS_GET_PROCS, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0) as usize }
}

pub fn kill_service(name: &str) -> u64 {
    unsafe { syscall4(SYS_KILL_SERVICE, name.as_ptr() as u64, name.len() as u64, 0, 0) }
}

pub fn shm_create(pages: usize) -> u64 {
    unsafe { syscall4(SYS_SHM_CREATE, pages as u64, 0, 0, 0) }
}

pub fn shm_map(cap_slot: u64, virt_addr: u64) -> u64 {
    unsafe { syscall4(SYS_SHM_MAP, cap_slot, virt_addr, 0, 0) }
}

pub fn cap_mint(src_slot: u64, new_rights: u8) -> u64 {
    unsafe { syscall4(SYS_CAP_MINT, src_slot, new_rights as u64, 0, 0) }
}

#[inline(always)]
pub fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    unsafe {
        asm!(
            "lfence",
            "rdtsc",
            lateout("eax") lo,
            lateout("edx") hi,
            options(nomem, nostack)
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// Буферизованный вывод: собирает всю строку в памяти процесса и отправляет в ядро одним атомарным syscall
pub struct LineBuffer {
    buf: [u8; 256],
    len: usize,
}

impl LineBuffer {
    pub const fn new() -> Self {
        Self {
            buf: [0; 256],
            len: 0,
        }
    }

    pub fn flush(&mut self) {
        if self.len > 0 {
            if let Ok(s) = core::str::from_utf8(&self.buf[..self.len]) {
                log_str(s);
            }
            self.len = 0;
        }
    }
}

impl Write for LineBuffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ({
        use core::fmt::Write;
        let mut lb = $crate::LineBuffer::new();
        let _ = write!(lb, $($arg)*);
        lb.flush();
    });
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => ({
        use core::fmt::Write;
        let mut lb = $crate::LineBuffer::new();
        let _ = writeln!(lb, $($arg)*);
        lb.flush();
    });
}

pub fn ipc_call(cap_slot: u64, msg: &mut IpcMessage) -> u64 {
    unsafe { syscall4(SYS_IPC_CALL, cap_slot, msg as *mut IpcMessage as u64, 0, 0) }
}

pub fn ipc_recv(cap_slot: u64, msg: &mut IpcMessage) -> u64 {
    unsafe { syscall4(SYS_IPC_RECV, cap_slot, msg as *mut IpcMessage as u64, 0, 0) }
}

pub fn ipc_reply(cap_slot: u64, msg: &IpcMessage) -> u64 {
    unsafe { syscall4(SYS_IPC_REPLY, cap_slot, msg as *const IpcMessage as u64, 0, 0) }
}

pub fn notify(cap_slot: u64, bits: u64) {
    unsafe { syscall4(SYS_NOTIFY, cap_slot, bits, 0, 0); }
}

pub fn wait_notify(cap_slot: u64) -> u64 {
    unsafe { syscall4(SYS_WAIT_NOTIFY, cap_slot, 0, 0, 0) }
}

pub fn io_in16(port: u16) -> u16 {
    unsafe { syscall4(SYS_IO_IN16, port as u64, 0, 0, 0) as u16 }
}

pub fn io_out16(port: u16, val: u16) {
    unsafe { syscall4(SYS_IO_OUT16, port as u64, val as u64, 0, 0); }
}

pub fn io_in32(port: u16) -> u32 {
    unsafe { syscall4(SYS_IO_IN32, port as u64, 0, 0, 0) as u32 }
}

pub fn io_out32(port: u16, val: u32) {
    unsafe { syscall4(SYS_IO_OUT32, port as u64, val as u64, 0, 0); }
}

pub fn dma_alloc(pages: usize, virt_addr: u64) -> u64 {
    unsafe { syscall4(SYS_DMA_ALLOC, pages as u64, virt_addr, 0, 0) }
}

pub fn pci_find_virtio_net(mmio_virt_addr: u64) -> u64 {
    unsafe { syscall4(SYS_PCI_VIRTIO_NET, mmio_virt_addr, 0, 0, 0) }
}

pub fn cap_drop(slot: u64, unmap_virt: u64) {
    unsafe { syscall4(SYS_CAP_DROP, slot, unmap_virt, 0, 0); }
}
