use core::cell::UnsafeCell;
use spin::Once;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

pub const DOUBLE_FAULT_IST_INDEX: u16 = 0;
const KERNEL_STACK_BYTES: usize = 4096 * 8;

#[repr(align(16))]
struct AlignedStack([u8; KERNEL_STACK_BYTES]);

struct SyncCell<T>(UnsafeCell<T>);
unsafe impl<T> Sync for SyncCell<T> {}

static RING0_STACK: SyncCell<AlignedStack> = SyncCell(UnsafeCell::new(AlignedStack([0; KERNEL_STACK_BYTES])));
static DF_STACK: SyncCell<AlignedStack> = SyncCell(UnsafeCell::new(AlignedStack([0; KERNEL_STACK_BYTES])));
static TSS: SyncCell<TaskStateSegment> = SyncCell(UnsafeCell::new(TaskStateSegment::new()));

pub static GDT: Once<(GlobalDescriptorTable, Selectors)> = Once::new();

pub struct Selectors {
    pub code_selector: SegmentSelector,
    pub data_selector: SegmentSelector,
    pub user_data_selector: SegmentSelector,
    pub user_code_selector: SegmentSelector,
    pub tss_selector: SegmentSelector,
}

/// Обновляет вершину стека ядра (RSP0) в TSS при переключении на другой поток
pub unsafe fn set_ring0_stack(stack_top: u64) {
    without_interrupts(|| {
        (*TSS.0.get()).privilege_stack_table[0] = VirtAddr::new(stack_top);
    });
}

pub fn init() {
    without_interrupts(|| {
        unsafe {
            let tss = &mut *TSS.0.get();
            let r0_start = VirtAddr::from_ptr(RING0_STACK.0.get());
            tss.privilege_stack_table[0] = r0_start + KERNEL_STACK_BYTES as u64;

            let df_start = VirtAddr::from_ptr(DF_STACK.0.get());
            tss.interrupt_stack_table[DOUBLE_FAULT_IST_INDEX as usize] =
                df_start + KERNEL_STACK_BYTES as u64;
        }

        let (gdt, selectors) = GDT.call_once(|| {
            let mut gdt = GlobalDescriptorTable::new();
            let code_selector = gdt.append(Descriptor::kernel_code_segment());
            let data_selector = gdt.append(Descriptor::kernel_data_segment());
            let user_data_selector = gdt.append(Descriptor::user_data_segment());
            let user_code_selector = gdt.append(Descriptor::user_code_segment());
            let tss_ref: &'static TaskStateSegment = unsafe { &*TSS.0.get() };
            let tss_selector = gdt.append(Descriptor::tss_segment(tss_ref));
            (
                gdt,
                Selectors {
                    code_selector,
                    data_selector,
                    user_data_selector,
                    user_code_selector,
                    tss_selector,
                },
            )
        });

        gdt.load();
        unsafe {
            CS::set_reg(selectors.code_selector);
            DS::set_reg(selectors.data_selector);
            ES::set_reg(selectors.data_selector);
            SS::set_reg(selectors.data_selector);
            load_tss(selectors.tss_selector);
        }
    });
}
