use crate::memory::{self, BuddyPageTableAlloc, PAGE_SIZE};
use common::PHYS_MEM_OFFSET;
use goblin::elf::{program_header::PT_LOAD, Elf};
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, Size4KiB,
};
use x86_64::VirtAddr;

const USER_SPACE_LIMIT: u64 = 0x0000_8000_0000_0000;
const USER_STACK_BASE: u64 = 0x0000_0000_7000_0000;
const USER_STACK_PAGES: u64 = 4;

pub fn find_in_tar<'a>(tar_data: &'a [u8], filename: &str) -> Option<&'a [u8]> {
    let mut offset = 0;
    while offset + 512 <= tar_data.len() {
        let header = &tar_data[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = core::str::from_utf8(&header[..name_end])
            .ok()?
            .trim_start_matches("./");

        let size_str = core::str::from_utf8(&header[124..135])
            .ok()?
            .trim_matches('\0')
            .trim();
        let file_size = usize::from_str_radix(size_str, 8).unwrap_or(0);

        let data_start = offset + 512;
        let data_end = data_start.checked_add(file_size)?;
        if name == filename && data_end <= tar_data.len() {
            return Some(&tar_data[data_start..data_end]);
        }

        let blocks = (file_size + 511) / 512;
        offset = data_start.checked_add(blocks * 512)?;
    }
    None
}

/// Создаёт изолированное адресное пространство (PML4) для процесса Ring 3.
/// При ошибке на любом этапе автоматически освобождает уже выделенные кадры и таблицы.
pub unsafe fn load_user_elf_isolated(elf_bytes: &[u8], phys_offset: u64) -> Option<(u64, u64, u64)> {
    let elf = Elf::parse(elf_bytes).ok()?;
    let mut frame_alloc = BuddyPageTableAlloc;

    let new_pml4_frame = frame_alloc.allocate_frame()?;
    let new_pml4_phys = new_pml4_frame.start_address().as_u64();
    let new_pml4_virt = (new_pml4_phys + phys_offset) as *mut PageTable;

    let (curr_pml4_frame, _) = Cr3::read();
    let curr_pml4_virt = (curr_pml4_frame.start_address().as_u64() + phys_offset) as *const PageTable;

    // Копируем верхнюю половину (Higher Half: ядро и Direct Physical Map)
    let new_pml4_ref = &mut *new_pml4_virt;
    let curr_pml4_ref = &*curr_pml4_virt;
    for i in 256..512 {
        new_pml4_ref[i] = curr_pml4_ref[i].clone();
    }

    let result = load_segments_and_stack(&elf, elf_bytes, new_pml4_virt, phys_offset, &mut frame_alloc);
    if result.is_none() {
        free_user_address_space(new_pml4_phys, phys_offset);
    }
    result.map(|(entry, stack_top)| (new_pml4_phys, entry, stack_top))
}

unsafe fn load_segments_and_stack(
    elf: &Elf,
    elf_bytes: &[u8],
    pml4_virt: *mut PageTable,
    phys_offset: u64,
    frame_alloc: &mut BuddyPageTableAlloc,
) -> Option<(u64, u64)> {
    let mut mapper = OffsetPageTable::new(&mut *pml4_virt, VirtAddr::new(phys_offset));
    let user_flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    for ph in &elf.program_headers {
        if ph.p_type != PT_LOAD || ph.p_memsz == 0 {
            continue;
        }
        let seg_end = ph.p_vaddr.checked_add(ph.p_memsz)?;
        if seg_end >= USER_SPACE_LIMIT || ph.p_filesz > ph.p_memsz {
            return None;
        }
        let file_end = (ph.p_offset as usize).checked_add(ph.p_filesz as usize)?;
        if file_end > elf_bytes.len() {
            return None;
        }

        let start_virt = ph.p_vaddr & !0xFFF;
        let end_virt = (seg_end + 0xFFF) & !0xFFF;

        for vaddr in (start_virt..end_virt).step_by(PAGE_SIZE) {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(vaddr));
            let frame = if let Ok(existing) = mapper.translate_page(page) {
                existing
            } else {
                let f = frame_alloc.allocate_frame()?;
                mapper.map_to(page, f, user_flags, frame_alloc).ok()?.flush();
                f
            };

            let page_start = vaddr;
            let page_end = vaddr + PAGE_SIZE as u64;
            let seg_file_start = ph.p_vaddr;
            let seg_file_end = ph.p_vaddr + ph.p_filesz;

            let copy_start = core::cmp::max(page_start, seg_file_start);
            let copy_end = core::cmp::min(page_end, seg_file_end);

            if copy_end > copy_start {
                let dst_offset = (copy_start - page_start) as usize;
                let src_offset = (ph.p_offset + (copy_start - seg_file_start)) as usize;
                let len = (copy_end - copy_start) as usize;
                let dst_ptr = (frame.start_address().as_u64() + PHYS_MEM_OFFSET) as *mut u8;
                core::ptr::copy_nonoverlapping(
                    elf_bytes.as_ptr().add(src_offset),
                    dst_ptr.add(dst_offset),
                    len,
                );
            }
        }
    }

    for i in 0..USER_STACK_PAGES {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(
            USER_STACK_BASE + i * PAGE_SIZE as u64,
        ));
        let frame = frame_alloc.allocate_frame()?;
        mapper
            .map_to(page, frame, user_flags, frame_alloc)
            .ok()?
            .flush();
    }

    Some((elf.entry, USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE as u64))
}

/// Освобождает все пользовательские физические страницы и таблицы уровней PT/PD/PDPT/PML4 (0..256)
pub unsafe fn free_user_address_space(pml4_phys: u64, phys_offset: u64) {
    if pml4_phys == 0 {
        return;
    }
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut alloc_guard = memory::ALLOCATOR.0.lock();
        let pml4 = &*((pml4_phys + phys_offset) as *const PageTable);

        for i4 in 0..256 {
            if !pml4[i4].flags().contains(PageTableFlags::PRESENT) {
                continue;
            }
            let pdpt_phys = pml4[i4].addr().as_u64();
            let pdpt = &*((pdpt_phys + phys_offset) as *const PageTable);

            for i3 in 0..512 {
                if !pdpt[i3].flags().contains(PageTableFlags::PRESENT)
                    || pdpt[i3].flags().contains(PageTableFlags::HUGE_PAGE)
                {
                    continue;
                }
                let pd_phys = pdpt[i3].addr().as_u64();
                let pd = &*((pd_phys + phys_offset) as *const PageTable);

                for i2 in 0..512 {
                    if !pd[i2].flags().contains(PageTableFlags::PRESENT)
                        || pd[i2].flags().contains(PageTableFlags::HUGE_PAGE)
                    {
                        continue;
                    }
                    let pt_phys = pd[i2].addr().as_u64();
                    let pt = &*((pt_phys + phys_offset) as *const PageTable);

                    for i1 in 0..512 {
                        let flags = pt[i1].flags();
                        if flags.contains(PageTableFlags::PRESENT)
                            && !flags.contains(PageTableFlags::BIT_9)
                        {
                            let page_phys = pt[i1].addr().as_u64();
                            alloc_guard.buddy.free_phys(page_phys, 0);
                        }
                    }
                    alloc_guard.buddy.free_phys(pt_phys, 0);
                }
                alloc_guard.buddy.free_phys(pd_phys, 0);
            }
            alloc_guard.buddy.free_phys(pdpt_phys, 0);
        }
        alloc_guard.buddy.free_phys(pml4_phys, 0);
    });
}
