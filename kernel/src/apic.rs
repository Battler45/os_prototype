use common::PHYS_MEM_OFFSET;
use core::ptr::{read_volatile, write_volatile};
use x86_64::instructions::port::Port;
use x86_64::registers::model_specific::Msr;

const IA32_APIC_BASE_MSR: u32 = 0x1B;
const APIC_REG_TPR: usize = 0x080;
const APIC_REG_EOI: usize = 0x0B0;
const APIC_REG_SVR: usize = 0x0F0;
const APIC_REG_LVT_TIMER: usize = 0x320;
const APIC_REG_TIMER_INITCNT: usize = 0x380;
const APIC_REG_TIMER_DIV: usize = 0x3E0;

pub const TIMER_INTERRUPT_VECTOR: u8 = 32;
pub const KBD_INTERRUPT_VECTOR: u8 = 33;

static mut LAPIC_VIRT_BASE: u64 = 0;

unsafe fn lapic_read(offset: usize) -> u32 {
    read_volatile((LAPIC_VIRT_BASE + offset as u64) as *const u32)
}

unsafe fn lapic_write(offset: usize, value: u32) {
    write_volatile((LAPIC_VIRT_BASE + offset as u64) as *mut u32, value);
}

pub unsafe fn disable_legacy_pic() {
    let mut cmd_master: Port<u8> = Port::new(0x20);
    let mut data_master: Port<u8> = Port::new(0x21);
    let mut cmd_slave: Port<u8> = Port::new(0xA0);
    let mut data_slave: Port<u8> = Port::new(0xA1);

    cmd_master.write(0x11);
    cmd_slave.write(0x11);
    data_master.write(0x20);
    data_slave.write(0x28);
    data_master.write(0x04);
    data_slave.write(0x02);
    data_master.write(0x01);
    data_slave.write(0x01);

    data_master.write(0xFF);
    data_slave.write(0xFF);
}

pub unsafe fn init() {
    disable_legacy_pic();

    let apic_base_msr = Msr::new(IA32_APIC_BASE_MSR).read();
    let lapic_phys = apic_base_msr & 0xFFFF_F000;
    LAPIC_VIRT_BASE = lapic_phys + PHYS_MEM_OFFSET;

    lapic_write(APIC_REG_TPR, 0);

    let svr = lapic_read(APIC_REG_SVR);
    lapic_write(APIC_REG_SVR, svr | 0x100 | 0xFF);

    lapic_write(APIC_REG_TIMER_DIV, 0x3);
    lapic_write(APIC_REG_LVT_TIMER, (TIMER_INTERRUPT_VECTOR as u32) | 0x20000);
    lapic_write(APIC_REG_TIMER_INITCNT, 100_000);
}

pub unsafe fn end_of_interrupt() {
    if LAPIC_VIRT_BASE != 0 {
        lapic_write(APIC_REG_EOI, 0);
    }
}
