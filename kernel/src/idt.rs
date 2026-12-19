use crate::proc::{ProcState, PROC_MGR};
use crate::{apic, fb_console, gdt, sched};
use core::fmt::Write;
use spin::Once;
use uart_16550::SerialPort;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};
use x86_64::structures::paging::PhysFrame;
use x86_64::PhysAddr;

static EARLY_IDT: Once<InterruptDescriptorTable> = Once::new();
static IDT: Once<InterruptDescriptorTable> = Once::new();

pub fn init_early() {
    let idt = EARLY_IDT.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        idt.page_fault.set_handler_fn(page_fault_handler);
        idt.general_protection_fault.set_handler_fn(gp_fault_handler);
        idt.double_fault.set_handler_fn(double_fault_handler);
        idt
    });
    idt.load();
}

pub fn init() {
    let idt = IDT.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();
        idt.breakpoint.set_handler_fn(breakpoint_handler);
        idt.page_fault.set_handler_fn(page_fault_handler);
        idt.general_protection_fault.set_handler_fn(gp_fault_handler);
        unsafe {
            idt.double_fault
                .set_handler_fn(double_fault_handler)
                .set_stack_index(gdt::DOUBLE_FAULT_IST_INDEX);
        }
        idt[apic::TIMER_INTERRUPT_VECTOR].set_handler_fn(timer_interrupt_handler);
        idt
    });
    idt.load();
}

extern "x86-interrupt" fn timer_interrupt_handler(_stack_frame: InterruptStackFrame) {
    unsafe {
        apic::end_of_interrupt();
    }
    let next_quad = sched::SCHEDULER.try_lock().and_then(|mut s| s.schedule_next());
    if let Some((prev, next, next_pml4, next_kstack)) = next_quad {
        unsafe {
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
            sched::switch_context(prev, next);
        }
    }
}



extern "x86-interrupt" fn gp_fault_handler(stack_frame: InterruptStackFrame, error_code: u64) {
    let mut serial = unsafe { SerialPort::new(0x3F8) };
    let _ = writeln!(serial, "[IDT] GP FAULT (err={:#x})\n{:#?}", error_code, stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn breakpoint_handler(stack_frame: InterruptStackFrame) {
    let mut serial = unsafe { SerialPort::new(0x3F8) };
    let _ = writeln!(serial, "[IDT] BREAKPOINT\n{:#?}", stack_frame);
}

extern "x86-interrupt" fn page_fault_handler(
    stack_frame: InterruptStackFrame,
    error_code: PageFaultErrorCode,
) {
    use x86_64::registers::control::Cr2;
    if error_code.contains(PageFaultErrorCode::USER_MODE) {
        let crashed_pid = sched::SCHEDULER.lock().current_pid();
        {
            let mut mgr = PROC_MGR.lock();
            if let Some(p) = mgr.procs.iter_mut().find(|p| p.pid == crashed_pid) {
                p.state = ProcState::Crashed;
                let revoked = p.cspace.revoke_all();
                let mut msg = alloc::string::String::new();
                let _ = writeln!(
                    msg,
                    "\n[KERNEL FAULT ISOLATION] User service PID {} crashed! Revoked {} capabilities.",
                    crashed_pid, revoked
                );
                fb_console::FB_CONSOLE.lock().write_str(&msg, 0x00_E7_4C_3C);
            }
        }
        sched::SCHEDULER.lock().mark_pid_dead(crashed_pid);
        loop {
            x86_64::instructions::interrupts::enable_and_hlt();
        }
    }

    let mut serial = unsafe { SerialPort::new(0x3F8) };
    let _ = writeln!(
        serial,
        "[IDT] KERNEL PAGE FAULT at {:?}, err={:?}\n{:#?}",
        Cr2::read(),
        error_code,
        stack_frame
    );
    loop {
        x86_64::instructions::hlt();
    }
}

extern "x86-interrupt" fn double_fault_handler(
    stack_frame: InterruptStackFrame,
    _error_code: u64,
) -> ! {
    let mut serial = unsafe { SerialPort::new(0x3F8) };
    let _ = writeln!(serial, "[IDT] DOUBLE FAULT\n{:#?}", stack_frame);
    loop {
        x86_64::instructions::hlt();
    }
}
