#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use common::{
    BootInfo, FramebufferInfo, MemoryRegion, MemoryRegionKind, KERNEL_VIRT_BASE, PHYS_MEM_OFFSET,
};
use core::arch::asm;
use goblin::elf::{program_header::PT_LOAD, Elf};
use uefi::boot::{AllocateType, MemoryType, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::fs::FileSystem;
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;
use uefi::proto::console::gop::{GraphicsOutput, PixelFormat};
use uefi::table::cfg::ACPI2_GUID;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, Page, PageSize, PageTable, PageTableFlags, PhysFrame,
    Size2MiB, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};

struct UefiFrameAllocator;

unsafe impl FrameAllocator<Size4KiB> for UefiFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let addr = uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, 1)
            .ok()?
            .as_ptr() as u64;
        unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, 4096);
        }
        Some(PhysFrame::containing_address(PhysAddr::new(addr)))
    }
}

fn read_file(fs: &mut FileSystem, path: &uefi::CStr16) -> Option<Vec<u8>> {
    fs.read(path).ok()
}

#[entry]
fn main() -> Status {
    uefi::helpers::init().unwrap();
    log::info!("[BOOT] UEFI Bootloader started");

    // 1. Получение параметров GOP
    let gop_handle = uefi::boot::get_handle_for_protocol::<GraphicsOutput>()
        .expect("Failed to get GOP handle");
    let mut gop: ScopedProtocol<GraphicsOutput> = unsafe {
        uefi::boot::open_protocol::<GraphicsOutput>(
            OpenProtocolParams {
                handle: gop_handle,
                agent: uefi::boot::image_handle(),
                controller: None,
            },
            OpenProtocolAttributes::GetProtocol,
        )
        .expect("Failed to open GOP")
    };

    let mode_info = gop.current_mode_info();
    let (width, height) = mode_info.resolution();
    let stride = mode_info.stride();
    let is_bgr = matches!(mode_info.pixel_format(), PixelFormat::Bgr);
    let mut fb = gop.frame_buffer();
    let fb_info = FramebufferInfo {
        addr: fb.as_mut_ptr() as u64,
        size: fb.size(),
        width,
        height,
        stride,
        is_bgr,
    };
    drop(gop);

    // 2. Поиск таблицы ACPI 2.0 (RSDP)
    let rsdp_addr = uefi::system::with_config_table(|entries| {
        entries
            .iter()
            .find(|e| e.guid == ACPI2_GUID)
            .map(|e| e.address as u64)
            .unwrap_or(0)
    });

    // 3. Чтение kernel.elf и загрузка встроенного initrd.tar
    let image_handle = uefi::boot::image_handle();
    let sfs = uefi::boot::get_image_file_system(image_handle)
        .expect("Failed to open image file system");
    let mut fs = FileSystem::new(sfs);

    let kernel_bytes = read_file(&mut fs, cstr16!("\\kernel.elf"))
        .expect("Failed to read \\kernel.elf");
    log::info!("[BOOT] Read kernel.elf ({} bytes)", kernel_bytes.len());

    let initrd_data: &[u8] = include_bytes!("../../build_initrd/initrd.tar");
    let (initrd_addr, initrd_len) = if !initrd_data.is_empty() {
        let pages = (initrd_data.len() + 4095) / 4096;
        let ptr = uefi::boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, pages)
            .expect("Failed to allocate initrd pages")
            .as_ptr();
        unsafe {
            core::ptr::copy_nonoverlapping(initrd_data.as_ptr(), ptr, initrd_data.len());
        }
        (ptr as u64, initrd_data.len())
    } else {
        (0, 0)
    };

    // 4. Разбор ELF-файла ядра
    let elf = Elf::parse(&kernel_bytes).expect("Failed to parse kernel.elf");
    let entry_point = elf.entry;

    // 5. Создание новой таблицы страниц PML4
    let mut frame_allocator = UefiFrameAllocator;
    let pml4_frame = frame_allocator
        .allocate_frame()
        .expect("Failed to allocate PML4");
    let pml4_ptr = pml4_frame.start_address().as_u64() as *mut PageTable;
    let mut mapper = unsafe { OffsetPageTable::new(&mut *pml4_ptr, VirtAddr::new(0)) };

    // 5a. Identity mapping нижних 4 ГБ
    for addr in (0..0x1_0000_0000u64).step_by(Size2MiB::SIZE as usize) {
        let frame = PhysFrame::<Size2MiB>::containing_address(PhysAddr::new(addr));
        let page = Page::<Size2MiB>::containing_address(VirtAddr::new(addr));
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        unsafe {
            mapper
                .map_to(page, frame, flags, &mut frame_allocator)
                .unwrap()
                .flush();
        }
    }

    // 5b. Direct Physical Map (первые 4 ГБ физической памяти)
    for addr in (0..0x1_0000_0000u64).step_by(Size2MiB::SIZE as usize) {
        let frame = PhysFrame::<Size2MiB>::containing_address(PhysAddr::new(addr));
        let page = Page::<Size2MiB>::containing_address(VirtAddr::new(PHYS_MEM_OFFSET + addr));
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        unsafe {
            mapper
                .map_to(page, frame, flags, &mut frame_allocator)
                .unwrap()
                .flush();
        }
    }

    // 5b-extra. Маппинг фреймбуфера GOP
    let fb_start = fb_info.addr & !0x1F_FFFF;
    let fb_end = (fb_info.addr + fb_info.size as u64 + 0x1F_FFFF) & !0x1F_FFFF;
    for addr in (fb_start..fb_end).step_by(Size2MiB::SIZE as usize) {
        let frame = PhysFrame::<Size2MiB>::containing_address(PhysAddr::new(addr));
        let page = Page::<Size2MiB>::containing_address(VirtAddr::new(PHYS_MEM_OFFSET + addr));
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        unsafe {
            if let Ok(flusher) = mapper.map_to(page, frame, flags, &mut frame_allocator) {
                flusher.flush();
            }
        }
    }

    // 5c. Единое непрерывное выделение и загрузка всех PT_LOAD сегментов ядра
    let mut min_vaddr = u64::MAX;
    let mut max_vaddr = 0u64;
    for ph in &elf.program_headers {
        if ph.p_type == PT_LOAD && ph.p_memsz > 0 {
            min_vaddr = core::cmp::min(min_vaddr, ph.p_vaddr);
            max_vaddr = core::cmp::max(max_vaddr, ph.p_vaddr + ph.p_memsz);
        }
    }
    assert!(min_vaddr >= KERNEL_VIRT_BASE && max_vaddr > min_vaddr);

    let aligned_start = min_vaddr & !0xFFF;
    let aligned_end = (max_vaddr + 0xFFF) & !0xFFF;
    let total_pages = ((aligned_end - aligned_start) / 4096) as usize;

    let kernel_phys_base = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        total_pages,
    )
    .expect("Failed to allocate contiguous memory for kernel")
    .as_ptr();

    unsafe {
        core::ptr::write_bytes(kernel_phys_base, 0, total_pages * 4096);
    }

    for ph in &elf.program_headers {
        if ph.p_type == PT_LOAD && ph.p_filesz > 0 {
            let offset_in_image = (ph.p_vaddr - aligned_start) as usize;
            unsafe {
                let src = kernel_bytes.as_ptr().add(ph.p_offset as usize);
                let dst = kernel_phys_base.add(offset_in_image);
                core::ptr::copy_nonoverlapping(src, dst, ph.p_filesz as usize);
            }
        }
    }

    let kernel_flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
    for i in 0..total_pages {
        let offset = (i * 4096) as u64;
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(aligned_start + offset));
        let frame = PhysFrame::<Size4KiB>::containing_address(PhysAddr::new(
            (kernel_phys_base as u64) + offset,
        ));
        unsafe {
            mapper
                .map_to(page, frame, kernel_flags, &mut frame_allocator)
                .unwrap()
                .flush();
        }
    }

    // 6. Выделение буферов под карту памяти, BootInfo и стек ядра (64 КБ)
    let mmap_buf_pages = 4;
    let mmap_buf_ptr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        mmap_buf_pages,
    )
    .expect("Failed to allocate memory map buffer")
    .as_ptr() as *mut MemoryRegion;

    let boot_info_ptr = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        1,
    )
    .expect("Failed to allocate BootInfo page")
    .as_ptr() as *mut BootInfo;

    let stack_pages = 16;
    let stack_phys = uefi::boot::allocate_pages(
        AllocateType::AnyPages,
        MemoryType::LOADER_DATA,
        stack_pages,
    )
    .expect("Failed to allocate kernel stack")
    .as_ptr() as u64;
    let stack_top_virt = stack_phys + (stack_pages as u64 * 4096) + PHYS_MEM_OFFSET;

    log::info!(
        "[BOOT] Mapped {} kernel pages ({:#x}..{:#x}), jumping to kernel...",
        total_pages,
        aligned_start,
        aligned_end
    );

    // 7. Выход из UEFI Boot Services
    let uefi_mmap = unsafe { uefi::boot::exit_boot_services(MemoryType::LOADER_DATA) };

    let mut region_count = 0usize;
    let max_regions = (mmap_buf_pages * 4096) / core::mem::size_of::<MemoryRegion>();
    for desc in uefi_mmap.entries() {
        if region_count >= max_regions {
            break;
        }
        let kind = match desc.ty {
            MemoryType::CONVENTIONAL => MemoryRegionKind::Usable,
            MemoryType::ACPI_RECLAIM => MemoryRegionKind::AcpiReclaimable,
            MemoryType::LOADER_CODE | MemoryType::LOADER_DATA => MemoryRegionKind::Bootloader,
            _ => MemoryRegionKind::Reserved,
        };
        unsafe {
            mmap_buf_ptr.add(region_count).write(MemoryRegion {
                start: desc.phys_start,
                len: desc.page_count * 4096,
                kind,
            });
        }
        region_count += 1;
    }

        unsafe {
        boot_info_ptr.write(BootInfo {
            phys_mem_offset: PHYS_MEM_OFFSET,
            framebuffer: fb_info,
            memory_map_addr: mmap_buf_ptr as u64,
            memory_map_len: region_count,
            rsdp_addr,
            initrd_addr,
            initrd_len,
        });
    }

    // 8. Атомарное переключение CR3, установка нового RSP и переход в kernel_main
    let pml4_phys = pml4_frame.start_address().as_u64();
    let boot_info_virt = (boot_info_ptr as u64) + PHYS_MEM_OFFSET;

    unsafe {
        asm!(
            "cli",
            "mov cr3, {pml4}",
            "mov rsp, {stack}",
            "xor rbp, rbp",
            "jmp rax",
            pml4 = in(reg) pml4_phys,
            stack = in(reg) stack_top_virt,
            in("rax") entry_point,
            in("rdi") boot_info_virt,
            options(noreturn)
        );
    }
}
