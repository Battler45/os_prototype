#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]

extern crate alloc;

mod apic;
mod cap;
mod elf_loader;
mod fb_console;
mod gdt;
mod idt;
mod memory;
mod proc;
mod sched;
mod syscall;

use common::BootInfo;
use core::fmt::Write;
use core::panic::PanicInfo;
use uart_16550::SerialPort;

#[no_mangle]
pub extern "sysv64" fn kernel_main(boot_info_ptr: *const BootInfo) -> ! {
    let mut serial = unsafe { SerialPort::new(0x3F8) };
    serial.init();

    idt::init_early();
    gdt::init();
    idt::init();

    let boot_info = unsafe { &*boot_info_ptr };
    let phys_offset = boot_info.phys_mem_offset;

    unsafe {
        memory::ALLOCATOR.0.lock().buddy.init(boot_info);
    }
    let free_mb = memory::ALLOCATOR.0.lock().buddy.free_memory_mb();

    fb_console::FB_CONSOLE.lock().init(&boot_info.framebuffer, phys_offset);
    fb_console::FB_CONSOLE.lock().write_str(
        "=== Rust Microkernel OS (x86_64 | Capabilities | Hybrid IPC) ===\n",
        0x00_5D_AD_E2,
    );
    let _ = writeln!(serial, "[KERNEL] Ready. Free RAM: {} MB", free_mb);

    cap::init();
    {
        let mut mgr = proc::PROC_MGR.lock();
        mgr.initrd_phys = boot_info.initrd_addr;
        mgr.initrd_len = boot_info.initrd_len;
    }

    unsafe {
        syscall::init();
        sched::SCHEDULER.lock().init_bootstrap_thread();
        apic::init();
    }

    // Создаём ровно один экземпляр супервизора init (PID 1)
    let pid = proc::PROC_MGR.lock().spawn("init").expect("Failed to spawn init");
    let _ = writeln!(serial, "[KERNEL] Spawned init with PID {}", pid);
    x86_64::instructions::interrupts::enable();

    // Поток 0 (Idle) ждёт прерываний таймера APIC
    loop {
        x86_64::instructions::hlt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut serial = unsafe { SerialPort::new(0x3F8) };
    let _ = writeln!(serial, "[KERNEL PANIC] {}", info);
    fb_console::FB_CONSOLE.lock().write_str("\n[KERNEL PANIC]\n", 0x00_E7_4C_3C);
    loop {
        x86_64::instructions::hlt();
    }
}
