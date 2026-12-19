use common::{BootInfo, MemoryRegion, MemoryRegionKind, PHYS_MEM_OFFSET};
use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

pub const PAGE_SIZE: usize = 4096;
const MAX_ORDER: usize = 11; // До 2^10 * 4КБ = 4 МБ непрерывных блоков
const SLAB_COUNT: usize = 7;

const fn slab_size(index: usize) -> usize {
    32usize << index // 32, 64, 128, 256, 512, 1024, 2048 байт
}

#[repr(C)]
struct FreeBlock {
    next: *mut FreeBlock,
}

pub struct BuddyAllocator {
    free_lists: [*mut FreeBlock; MAX_ORDER],
    phys_mem_offset: u64,
    total_free_bytes: usize,
}

unsafe impl Send for BuddyAllocator {}

impl BuddyAllocator {
    pub const fn new() -> Self {
        Self {
            free_lists: [ptr::null_mut(); MAX_ORDER],
            phys_mem_offset: 0,
            total_free_bytes: 0,
        }
    }

    pub unsafe fn init(&mut self, boot_info: &BootInfo) {
        self.phys_mem_offset = boot_info.phys_mem_offset;
        let regions = core::slice::from_raw_parts(
            (boot_info.memory_map_addr + boot_info.phys_mem_offset) as *const MemoryRegion,
            boot_info.memory_map_len,
        );

        for region in regions {
            if region.kind != MemoryRegionKind::Usable {
                continue;
            }
            let start = core::cmp::max(region.start, 0x10_0000);
            let end = region.start.saturating_add(region.len);
            if end <= start {
                continue;
            }

            let mut curr = (start + 4095) & !4095;
            let aligned_end = end & !4095;

            while curr + PAGE_SIZE as u64 <= aligned_end {
                let mut order = 0;
                while order + 1 < MAX_ORDER {
                    let block_size = (PAGE_SIZE << (order + 1)) as u64;
                    if curr % block_size == 0 && curr + block_size <= aligned_end {
                        order += 1;
                    } else {
                        break;
                    }
                }
                self.free_phys(curr, order);
                curr += (PAGE_SIZE << order) as u64;
            }
        }
    }

    pub unsafe fn alloc_phys(&mut self, order: usize) -> Option<u64> {
        if order >= MAX_ORDER {
            return None;
        }
        for current_order in order..MAX_ORDER {
            let block = self.free_lists[current_order];
            if block.is_null() {
                continue;
            }

            self.free_lists[current_order] = (*block).next;
            let phys_addr = (block as u64) - self.phys_mem_offset;

            let mut split_order = current_order;
            while split_order > order {
                split_order -= 1;
                let buddy_phys = phys_addr + (PAGE_SIZE << split_order) as u64;
                let buddy_virt = (buddy_phys + self.phys_mem_offset) as *mut FreeBlock;
                (*buddy_virt).next = self.free_lists[split_order];
                self.free_lists[split_order] = buddy_virt;
            }

            self.total_free_bytes -= PAGE_SIZE << order;
            return Some(phys_addr);
        }
        None
    }

    pub unsafe fn free_phys(&mut self, mut phys_addr: u64, mut order: usize) {
        self.total_free_bytes += PAGE_SIZE << order;
        while order + 1 < MAX_ORDER {
            let block_size = (PAGE_SIZE << order) as u64;
            let buddy_phys = phys_addr ^ block_size;
            let buddy_virt = (buddy_phys + self.phys_mem_offset) as *mut FreeBlock;

            let mut prev: *mut FreeBlock = ptr::null_mut();
            let mut curr = self.free_lists[order];
            let mut found = false;

            while !curr.is_null() {
                if curr == buddy_virt {
                    if prev.is_null() {
                        self.free_lists[order] = (*curr).next;
                    } else {
                        (*prev).next = (*curr).next;
                    }
                    found = true;
                    break;
                }
                prev = curr;
                curr = (*curr).next;
            }

            if found {
                phys_addr = core::cmp::min(phys_addr, buddy_phys);
                order += 1;
            } else {
                break;
            }
        }

        let block_virt = (phys_addr + self.phys_mem_offset) as *mut FreeBlock;
        (*block_virt).next = self.free_lists[order];
        self.free_lists[order] = block_virt;
    }

    pub fn free_memory_mb(&self) -> usize {
        self.total_free_bytes / (1024 * 1024)
    }
}

pub struct KernelHeap {
    pub buddy: BuddyAllocator,
    slabs: [*mut FreeBlock; SLAB_COUNT],
}

unsafe impl Send for KernelHeap {}

impl KernelHeap {
    pub const fn new() -> Self {
        Self {
            buddy: BuddyAllocator::new(),
            slabs: [ptr::null_mut(); SLAB_COUNT],
        }
    }

    fn find_slab_index(size: usize) -> Option<usize> {
        (0..SLAB_COUNT).find(|&i| slab_size(i) >= size)
    }

    unsafe fn alloc_slab(&mut self, index: usize) -> *mut u8 {
        if self.slabs[index].is_null() {
            let Some(phys) = self.buddy.alloc_phys(0) else {
                return ptr::null_mut();
            };
            let virt_base = (phys + self.buddy.phys_mem_offset) as *mut u8;
            let obj_size = slab_size(index);
            let count = PAGE_SIZE / obj_size;

            for i in 0..count {
                let slot = virt_base.add(i * obj_size) as *mut FreeBlock;
                (*slot).next = self.slabs[index];
                self.slabs[index] = slot;
            }
        }

        let block = self.slabs[index];
        self.slabs[index] = (*block).next;
        block as *mut u8
    }

    unsafe fn free_slab(&mut self, ptr: *mut u8, index: usize) {
        let block = ptr as *mut FreeBlock;
        (*block).next = self.slabs[index];
        self.slabs[index] = block;
    }
}

pub struct LockedHeap(pub Mutex<KernelHeap>);

#[global_allocator]
pub static ALLOCATOR: LockedHeap = LockedHeap(Mutex::new(KernelHeap::new()));

pub fn alloc_zeroed_phys(order: usize) -> Option<u64> {
    without_interrupts(|| unsafe {
        let phys = ALLOCATOR.0.lock().buddy.alloc_phys(order)?;
        let bytes = PAGE_SIZE << order;
        ptr::write_bytes((phys + PHYS_MEM_OFFSET) as *mut u8, 0, bytes);
        Some(phys)
    })
}

pub unsafe fn free_phys_block(phys: u64, order: usize) {
    without_interrupts(|| {
        ALLOCATOR.0.lock().buddy.free_phys(phys, order);
    });
}

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let size = core::cmp::max(layout.size(), layout.align());
            let mut heap = self.0.lock();

            if let Some(idx) = KernelHeap::find_slab_index(size) {
                return heap.alloc_slab(idx);
            }

            let pages = (size + PAGE_SIZE - 1) / PAGE_SIZE;
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            match heap.buddy.alloc_phys(order) {
                Some(phys) => (phys + heap.buddy.phys_mem_offset) as *mut u8,
                None => ptr::null_mut(),
            }
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        without_interrupts(|| {
            let size = core::cmp::max(layout.size(), layout.align());
            let mut heap = self.0.lock();

            if let Some(idx) = KernelHeap::find_slab_index(size) {
                heap.free_slab(ptr, idx);
                return;
            }

            let pages = (size + PAGE_SIZE - 1) / PAGE_SIZE;
            let order = pages.next_power_of_two().trailing_zeros() as usize;
            let phys = (ptr as u64) - heap.buddy.phys_mem_offset;
            heap.buddy.free_phys(phys, order);
        });
    }
}

pub struct BuddyPageTableAlloc;

unsafe impl FrameAllocator<Size4KiB> for BuddyPageTableAlloc {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let phys = alloc_zeroed_phys(0)?;
        Some(PhysFrame::containing_address(PhysAddr::new(phys)))
    }
}

pub struct AddressSpace {
    mapper: OffsetPageTable<'static>,
}

impl AddressSpace {
    pub unsafe fn current() -> Self {
        let (pml4_frame, _) = Cr3::read();
        let pml4_virt = (pml4_frame.start_address().as_u64() + PHYS_MEM_OFFSET) as *mut PageTable;
        Self {
            mapper: OffsetPageTable::new(&mut *pml4_virt, VirtAddr::new(PHYS_MEM_OFFSET)),
        }
    }

    pub unsafe fn map_range(
        &mut self,
        virt_base: u64,
        phys_base: u64,
        pages: usize,
        flags: PageTableFlags,
    ) {
        let mut alloc = BuddyPageTableAlloc;
        for i in 0..pages {
            let offset = (i * PAGE_SIZE) as u64;
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(virt_base + offset));
            let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(phys_base + offset));
            if self.mapper.translate_page(page).is_ok() {
                if let Ok((_, unmap_flusher)) = self.mapper.unmap(page) {
                    unmap_flusher.flush();
                }
            }
            if let Ok(flusher) = self.mapper.map_to(page, frame, flags, &mut alloc) {
                flusher.flush();
            }
        }
    }

    pub unsafe fn unmap_range(&mut self, virt_base: u64, pages: usize) {
        for i in 0..pages {
            let page =
                Page::<Size4KiB>::containing_address(VirtAddr::new(virt_base + (i * PAGE_SIZE) as u64));
            if let Ok((_, flusher)) = self.mapper.unmap(page) {
                flusher.flush();
            }
        }
    }
}
