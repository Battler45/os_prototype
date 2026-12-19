use crate::cap::{CapSlot, IpcEndpoint, KernelObject, NotificationObj, SharedMemObj};
use crate::memory::AddressSpace;
use crate::proc::{ProcState, PROC_MGR};
use crate::sched::{ThreadState, SCHEDULER};
use crate::{fb_console, gdt, memory, sched};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use common::*;
use core::arch::naked_asm;
use core::fmt::Write;
use core::mem::size_of;
use spin::Mutex;
use uart_16550::SerialPort;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::instructions::port::Port;
use x86_64::registers::control::{Efer, EferFlags};
use x86_64::registers::model_specific::{LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;
use x86_64::structures::paging::PageTableFlags;
use x86_64::VirtAddr;

const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000;
const ERR_SYSCALL: u64 = u64::MAX;

static KBD_RING: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

/// Проверяет, что весь диапазон [ptr, ptr + len) находится в пространстве пользователя
fn validate_user_range(ptr: u64, len: usize) -> bool {
    if ptr == 0 {
        return false;
    }
    match ptr.checked_add(len as u64) {
        Some(end) => end <= USER_SPACE_LIMIT,
        None => false,
    }
}

unsafe fn read_user_struct<T: Copy>(ptr: u64) -> Option<T> {
    if !validate_user_range(ptr, size_of::<T>()) {
        return None;
    }
    Some(core::ptr::read_unaligned(ptr as *const T))
}

unsafe fn write_user_struct<T: Copy>(ptr: u64, val: T) -> bool {
    if !validate_user_range(ptr, size_of::<T>()) {
        return false;
    }
    core::ptr::write_unaligned(ptr as *mut T, val);
    true
}

unsafe fn read_user_str<'a>(ptr: u64, len: u64, max_len: usize) -> Option<&'a str> {
    let len = len as usize;
    if len == 0 || len > max_len || !validate_user_range(ptr, len) {
        return None;
    }
    let slice = core::slice::from_raw_parts(ptr as *const u8, len);
    core::str::from_utf8(slice).ok()
}

fn current_cap(slot: usize, rights: u8) -> Option<CapSlot> {
    without_interrupts(|| {
        let pid = SCHEDULER.lock().current_pid();
        let mgr = PROC_MGR.lock();
        mgr.procs
            .iter()
            .find(|p| p.pid == pid)?
            .cspace
            .get(slot, rights)
            .cloned()
    })
}

fn current_endpoint(slot: usize, rights: u8) -> Option<Arc<Mutex<IpcEndpoint>>> {
    match current_cap(slot, rights)?.obj {
        KernelObject::Endpoint(ep) => Some(ep),
        _ => None,
    }
}

fn current_notification(slot: usize, rights: u8) -> Option<Arc<Mutex<NotificationObj>>> {
    match current_cap(slot, rights)?.obj {
        KernelObject::Notification(n) => Some(n),
        _ => None,
    }
}

#[no_mangle]
extern "sysv64" fn get_current_syscall_stack() -> u64 {
    without_interrupts(|| {
        let sched = SCHEDULER.lock();
        let top = sched.threads[sched.current].kernel_stack_top;
        if top > 4096 {
            top - 4096
        } else {
            top
        }
    })
}

pub unsafe fn init() {
    Efer::update(|flags| *flags |= EferFlags::SYSTEM_CALL_EXTENSIONS);
    let selectors = &gdt::GDT.get().unwrap().1;
    Star::write(
        selectors.user_code_selector,
        selectors.user_data_selector,
        selectors.code_selector,
        selectors.data_selector,
    )
    .expect("Failed to write STAR MSR");
    LStar::write(VirtAddr::new(syscall_entry as *const () as u64));
    SFMask::write(RFlags::INTERRUPT_FLAG);
}

#[unsafe(naked)]
unsafe extern "C" fn syscall_entry() {
    naked_asm!(
        "mov r8, rsp",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push r11",
        "push rax",
        "push r8",

        "call get_current_syscall_stack",
        "mov r9, rax",

        "pop r8",
        "pop rax",
        "pop r11",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",

        "mov rsp, r9",
        "push r8",
        "push rcx",
        "push r11",
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",

        "mov rcx, rdx",
        "mov rdx, rsi",
        "mov rsi, rdi",
        "mov rdi, rax",
        "call {handler}",

        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "pop r11",
        "pop rcx",
        "pop rsp",
        "sysretq",
        handler = sym syscall_dispatcher,
    );
}

/// Подсистема межпроцессного взаимодействия (Sync IPC + Async Notifications)
fn handle_ipc(num: u64, arg1: u64, arg2: u64) -> u64 {
    match num {
        SYS_IPC_CALL => {
            let Some(mut msg) = (unsafe { read_user_struct::<IpcMessage>(arg2) }) else {
                return ERR_SYSCALL;
            };
            let Some(ep_arc) = current_endpoint(arg1 as usize, CAP_RIGHT_CALL) else {
                return ERR_SYSCALL;
            };

            // Передача мандата SharedMemory серверу VFS
            if arg1 == 2 && (msg.tag == 10 || msg.tag == 11) {
                let Some(shm_cap) = current_cap(msg.arg1 as usize, CAP_RIGHT_READ) else {
                    return ERR_SYSCALL;
                };
                let inserted_slot = without_interrupts(|| {
                    let mut mgr = PROC_MGR.lock();
                    let vfs = mgr
                        .procs
                        .iter_mut()
                        .find(|p| p.name == "vfs_server" && p.state == ProcState::Running)?;
                    Some(vfs.cspace.insert(shm_cap.obj, shm_cap.rights) as u64)
                });
                let Some(slot) = inserted_slot else {
                    return ERR_SYSCALL;
                };
                msg.arg1 = slot;
            }

            let (client_idx, server_to_wake) = without_interrupts(|| {
                let c_idx = SCHEDULER.lock().current;
                let mut ep = ep_arc.lock();
                let srv = ep.enqueue_call(c_idx, msg);
                if let Some(srv_idx) = srv {
                    let mut sched = SCHEDULER.lock();
                    sched.threads[srv_idx].ipc_msg = msg;
                    sched.threads[srv_idx].state = ThreadState::Ready;
                }
                (c_idx, srv)
            });

            unsafe {
                sched::block_and_switch(server_to_wake);
            }

            let reply = without_interrupts(|| SCHEDULER.lock().threads[client_idx].ipc_msg);
            if unsafe { !write_user_struct(arg2, reply) } {
                return ERR_SYSCALL;
            }
            0
        }
        SYS_IPC_RECV => {
            if !validate_user_range(arg2, size_of::<IpcMessage>()) {
                return ERR_SYSCALL;
            }
            let Some(ep_arc) = current_endpoint(arg1 as usize, CAP_RIGHT_READ) else {
                return ERR_SYSCALL;
            };

            let (srv_idx, immediate_msg) = without_interrupts(|| {
                let s_idx = SCHEDULER.lock().current;
                let mut ep = ep_arc.lock();
                (s_idx, ep.dequeue_recv(s_idx))
            });

            let msg = if let Some(m) = immediate_msg {
                m
            } else {
                unsafe {
                    sched::block_and_switch(None);
                }
                without_interrupts(|| SCHEDULER.lock().threads[srv_idx].ipc_msg)
            };

            if unsafe { !write_user_struct(arg2, msg) } {
                return ERR_SYSCALL;
            }
            0
        }
        SYS_IPC_REPLY => {
            let Some(reply) = (unsafe { read_user_struct::<IpcMessage>(arg2) }) else {
                return ERR_SYSCALL;
            };
            let Some(ep_arc) = current_endpoint(arg1 as usize, CAP_RIGHT_WRITE) else {
                return ERR_SYSCALL;
            };

            without_interrupts(|| {
                let mut ep = ep_arc.lock();
                if let Some(client_idx) = ep.complete_reply() {
                    let mut sched = SCHEDULER.lock();
                    sched.threads[client_idx].ipc_msg = reply;
                    sched.threads[client_idx].state = ThreadState::Ready;
                }
            });
            0
        }
        SYS_NOTIFY => {
            let Some(notif) = current_notification(arg1 as usize, CAP_RIGHT_WRITE) else {
                return ERR_SYSCALL;
            };
            without_interrupts(|| {
                if let Some(waiter_idx) = notif.lock().signal(arg2) {
                    SCHEDULER.lock().threads[waiter_idx].state = ThreadState::Ready;
                }
            });
            0
        }
        SYS_WAIT_NOTIFY => {
            let Some(notif) = current_notification(arg1 as usize, CAP_RIGHT_READ) else {
                return ERR_SYSCALL;
            };
            let cur_idx = without_interrupts(|| SCHEDULER.lock().current);
            loop {
                let sig = without_interrupts(|| notif.lock().try_consume(cur_idx));
                if let Some(s) = sig {
                    return s;
                }
                unsafe {
                    sched::block_and_switch(None);
                }
            }
        }
        _ => ERR_SYSCALL,
    }
}

/// Подсистема управления памятью и мандатами (SharedMemory, DMA, Capabilities)
fn handle_memory(num: u64, arg1: u64, arg2: u64) -> u64 {
    match num {
        SYS_SHM_CREATE => {
            let pages = arg1 as usize;
            if pages == 0 || pages > 256 {
                return ERR_SYSCALL;
            }
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            let Some(phys) = memory::alloc_zeroed_phys(order) else {
                return ERR_SYSCALL;
            };

            let obj = KernelObject::SharedMem(Arc::new(SharedMemObj {
                phys_addr: phys,
                pages,
            }));

            without_interrupts(|| {
                let pid = SCHEDULER.lock().current_pid();
                let mut mgr = PROC_MGR.lock();
                mgr.procs
                    .iter_mut()
                    .find(|p| p.pid == pid)
                    .map(|p| p.cspace.insert(obj, CAP_RIGHT_ALL) as u64)
                    .unwrap_or(ERR_SYSCALL)
            })
        }
        SYS_SHM_MAP => {
            if (arg2 & 0xFFF) != 0 {
                return ERR_SYSCALL;
            }
            let Some(cap) = current_cap(arg1 as usize, CAP_RIGHT_READ) else {
                return ERR_SYSCALL;
            };
            let KernelObject::SharedMem(shm) = &cap.obj else {
                return ERR_SYSCALL;
            };
            let byte_len = shm.pages.saturating_mul(memory::PAGE_SIZE);
            if !validate_user_range(arg2, byte_len) {
                return ERR_SYSCALL;
            }
            unsafe {
                shm.map_to_current(arg2, (cap.rights & CAP_RIGHT_WRITE) != 0);
            }
            0
        }
        SYS_CAP_MINT => without_interrupts(|| {
            let pid = SCHEDULER.lock().current_pid();
            let mut mgr = PROC_MGR.lock();
            mgr.procs
                .iter_mut()
                .find(|p| p.pid == pid)
                .and_then(|p| p.cspace.mint(arg1 as usize, arg2 as u8))
                .map(|s| s as u64)
                .unwrap_or(ERR_SYSCALL)
        }),
        SYS_CAP_DROP => without_interrupts(|| {
            let pid = SCHEDULER.lock().current_pid();
            let mut mgr = PROC_MGR.lock();
            if let Some(p) = mgr.procs.iter_mut().find(|p| p.pid == pid) {
                if p.cspace.drop_slot(arg1 as usize) {
                    0
                } else {
                    ERR_SYSCALL
                }
            } else {
                ERR_SYSCALL
            }
        }),
        SYS_DMA_ALLOC => {
            let pages = arg1 as usize;
            if pages == 0 || pages > 64 || (arg2 & 0xFFF) != 0 {
                return ERR_SYSCALL;
            }
            let byte_len = pages * memory::PAGE_SIZE;
            if !validate_user_range(arg2, byte_len) {
                return ERR_SYSCALL;
            }
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            let Some(phys) = memory::alloc_zeroed_phys(order) else {
                return ERR_SYSCALL;
            };
            unsafe {
                let flags = PageTableFlags::PRESENT
                    | PageTableFlags::WRITABLE
                    | PageTableFlags::USER_ACCESSIBLE
                    | PageTableFlags::BIT_9;
                AddressSpace::current().map_range(arg2, phys, pages, flags);
            }
            phys
        }
        _ => ERR_SYSCALL,
    }
}

/// Подсистема управления процессами и супервизором Watchdog
fn handle_proc(num: u64, arg1: u64, arg2: u64) -> u64 {
    match num {
        SYS_YIELD => {
            core::hint::spin_loop();
            0
        }
        SYS_EXIT => {
            without_interrupts(|| {
                let pid = SCHEDULER.lock().current_pid();
                if let Some(p) = PROC_MGR.lock().procs.iter_mut().find(|p| p.pid == pid) {
                    p.state = ProcState::Exited;
                    let _ = p.cspace.revoke_all();
                }
                SCHEDULER.lock().mark_pid_dead(pid);
            });
            loop {
                x86_64::instructions::interrupts::enable_and_hlt();
            }
        }
        SYS_SPAWN => {
            let Some(name) = (unsafe { read_user_str(arg1, arg2, 64) }) else {
                return ERR_SYSCALL;
            };
            PROC_MGR
                .lock()
                .spawn(name)
                .map(|pid| pid as u64)
                .unwrap_or(ERR_SYSCALL)
        }
        SYS_WAIT_CRASH => {
            let crashed_pid = without_interrupts(|| {
                PROC_MGR
                    .lock()
                    .procs
                    .iter()
                    .find(|p| p.state == ProcState::Crashed)
                    .map(|p| p.pid)
            });
            if let Some(pid) = crashed_pid {
                if PROC_MGR.lock().respawn(pid) {
                    return pid as u64;
                }
            }
            0
        }
        SYS_GET_PROCS => {
            let buf_len = arg2 as usize;
            if buf_len < 64 || !validate_user_range(arg1, buf_len) {
                return 0;
            }
            let out = without_interrupts(|| {
                let mgr = PROC_MGR.lock();
                let mut s = alloc::string::String::new();
                for p in &mgr.procs {
                    let st = match p.state {
                        ProcState::Running => "RUNNING",
                        ProcState::Crashed => "CRASHED",
                        ProcState::Exited => "EXITED",
                    };
                    let _ = writeln!(
                        s,
                        "  PID {:<2} | {:<12} | {:<8} | restarts: {}",
                        p.pid, p.name, st, p.restarts
                    );
                }
                s
            });
            let copy_len = core::cmp::min(out.len(), buf_len);
            unsafe {
                core::ptr::copy_nonoverlapping(out.as_ptr(), arg1 as *mut u8, copy_len);
            }
            copy_len as u64
        }
        SYS_KILL_SERVICE => {
            let Some(target) = (unsafe { read_user_str(arg1, arg2, 64) }) else {
                return ERR_SYSCALL;
            };
            let killed = without_interrupts(|| {
                let mut mgr = PROC_MGR.lock();
                let p = mgr
                    .procs
                    .iter_mut()
                    .find(|p| p.name == target && p.state == ProcState::Running)?;
                p.state = ProcState::Crashed;
                let pid = p.pid;
                let revoked = p.cspace.revoke_all();
                SCHEDULER.lock().mark_pid_dead(pid);
                Some((pid, revoked))
            });

            if let Some((pid, revoked)) = killed {
                let mut log_msg = alloc::string::String::new();
                let _ = writeln!(
                    log_msg,
                    "\n[FAULT INJECTION] Service PID {} crashed! Revoked {} capabilities from CSpace.",
                    pid, revoked
                );
                fb_console::print_colored(&log_msg, 0x00_E7_4C_3C);
                return pid as u64;
            }
            0
        }
        _ => ERR_SYSCALL,
    }
}

/// Подсистема ввода-вывода, консоли, initrd и шины PCI
fn handle_device(num: u64, arg1: u64, arg2: u64) -> u64 {
    match num {
        SYS_LOG => {
            if let Some(msg) = unsafe { read_user_str(arg1, arg2, 512) } {
                without_interrupts(|| {
                    let mut serial = unsafe { SerialPort::new(0x3F8) };
                    if msg == "\x08" {
                        let _ = write!(serial, "\x08 \x08");
                    } else {
                        let _ = write!(serial, "{}", msg);
                    }
                    fb_console::FB_CONSOLE.lock().write_str(msg, 0x00_E5_E9_F0);
                });
            }
            0
        }
        SYS_IO_IN8 => {
            let port = arg1 as u16;
            if port == 0x60 || port == 0x64 {
                unsafe { Port::<u8>::new(port).read() as u64 }
            } else {
                ERR_SYSCALL
            }
        }
        SYS_IO_OUT8 => {
            let port = arg1 as u16;
            if port == 0x60 || port == 0x64 {
                unsafe {
                    Port::<u8>::new(port).write(arg2 as u8);
                }
                0
            } else {
                ERR_SYSCALL
            }
        }
        SYS_GET_INITRD => {
            let (phys, len) = without_interrupts(|| {
                let mgr = PROC_MGR.lock();
                (mgr.initrd_phys, mgr.initrd_len)
            });
            if arg1 == 0 {
                return len as u64;
            }
            if (arg1 & 0xFFF) != 0 || !validate_user_range(arg1, len) {
                return ERR_SYSCALL;
            }
            let pages = (len + 4095) / 4096;
            let flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::BIT_9;
            unsafe {
                AddressSpace::current().map_range(arg1, phys, pages, flags);
            }
            len as u64
        }
        SYS_KBD_PUSH => {
            without_interrupts(|| {
                KBD_RING.lock().push_back(arg1 as u8);
            });
            0
        }
        SYS_KBD_POP => {
            if let Some(b) = without_interrupts(|| KBD_RING.lock().pop_front()) {
                return b as u64;
            }
            unsafe {
                if (Port::<u8>::new(0x3FD).read() & 1) != 0 {
                    return match Port::<u8>::new(0x3F8).read() {
                        b'\r' => b'\n' as u64,
                        0x7F => 0x08,
                        ch => ch as u64,
                    };
                }
            }
            0
        }
        SYS_PCI_VIRTIO_NET => {
            if (arg1 & 0xFFF) != 0 || !validate_user_range(arg1, 4 * memory::PAGE_SIZE) {
                return 0;
            }
            unsafe { probe_virtio_net_pci(arg1) }
        }
        _ => ERR_SYSCALL,
    }
}

unsafe fn probe_virtio_net_pci(mmio_virt_base: u64) -> u64 {
    let mut cfg_addr: Port<u32> = Port::new(0xCF8);
    let mut cfg_data: Port<u32> = Port::new(0xCFC);
    let read_pci = |b: u32, d: u32, off: u32, ca: &mut Port<u32>, cd: &mut Port<u32>| -> u32 {
        ca.write(0x8000_0000 | (b << 16) | (d << 11) | (off & 0xFC));
        cd.read()
    };

    for bus in 0..8u32 {
        for dev in 0..32u32 {
            let id = read_pci(bus, dev, 0x00, &mut cfg_addr, &mut cfg_data);
            if id != 0x1041_1AF4 && id != 0x1000_1AF4 {
                continue;
            }

            cfg_addr.write(0x8000_0000 | (bus << 16) | (dev << 11) | 0x04);
            let cmd = cfg_data.read();
            cfg_data.write(cmd | 0x06);

            let bar4_lo = (read_pci(bus, dev, 0x20, &mut cfg_addr, &mut cfg_data) & !0xF) as u64;
            let bar4_hi = read_pci(bus, dev, 0x24, &mut cfg_addr, &mut cfg_data) as u64;
            let mmio_phys = (bar4_hi << 32) | bar4_lo;
            if mmio_phys == 0 {
                return 0;
            }

            let mut cap_ptr = (read_pci(bus, dev, 0x34, &mut cfg_addr, &mut cfg_data) & 0xFF) as u32;
            let (mut common_off, mut notify_off, mut dev_off) = (0u16, 0x3000u16, 0x2000u16);
            while cap_ptr != 0 {
                let hdr = read_pci(bus, dev, cap_ptr, &mut cfg_addr, &mut cfg_data);
                if (hdr & 0xFF) as u8 == 0x09 {
                    let off = read_pci(bus, dev, cap_ptr + 8, &mut cfg_addr, &mut cfg_data) as u16;
                    match ((hdr >> 24) & 0xFF) as u8 {
                        1 => common_off = off,
                        2 => notify_off = off,
                        4 => dev_off = off,
                        _ => {}
                    }
                }
                cap_ptr = (hdr >> 8) & 0xFF;
            }

            let flags = PageTableFlags::PRESENT
                | PageTableFlags::WRITABLE
                | PageTableFlags::USER_ACCESSIBLE
                | PageTableFlags::NO_CACHE
                | PageTableFlags::BIT_9;
            AddressSpace::current().map_range(mmio_virt_base, mmio_phys, 4, flags);
            return 1
                | ((common_off as u64) << 16)
                | ((notify_off as u64) << 32)
                | ((dev_off as u64) << 48);
        }
    }
    0
}

extern "sysv64" fn syscall_dispatcher(num: u64, arg1: u64, arg2: u64, _arg3: u64) -> u64 {
    match num {
        SYS_IPC_CALL | SYS_IPC_RECV | SYS_IPC_REPLY | SYS_NOTIFY | SYS_WAIT_NOTIFY => {
            handle_ipc(num, arg1, arg2)
        }
        SYS_SHM_CREATE | SYS_SHM_MAP | SYS_CAP_MINT | SYS_CAP_DROP | SYS_DMA_ALLOC => {
            handle_memory(num, arg1, arg2)
        }
        SYS_YIELD | SYS_EXIT | SYS_SPAWN | SYS_WAIT_CRASH | SYS_GET_PROCS | SYS_KILL_SERVICE => {
            handle_proc(num, arg1, arg2)
        }
        SYS_LOG | SYS_IO_IN8 | SYS_IO_OUT8 | SYS_GET_INITRD | SYS_KBD_PUSH | SYS_KBD_POP
        | SYS_PCI_VIRTIO_NET => handle_device(num, arg1, arg2),
        _ => ERR_SYSCALL,
    }
}
