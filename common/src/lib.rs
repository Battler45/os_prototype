#![no_std]

pub const PHYS_MEM_OFFSET: u64 = 0xFFFF_8000_0000_0000;
pub const KERNEL_VIRT_BASE: u64 = 0xFFFF_FFFF_8000_0000;

// Номера системных вызовов микроядра
pub const SYS_LOG: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_EXIT: u64 = 3;
pub const SYS_IPC_CALL: u64 = 4;
pub const SYS_IPC_RECV: u64 = 5;
pub const SYS_IPC_REPLY: u64 = 6;
pub const SYS_NOTIFY: u64 = 7;
pub const SYS_WAIT_NOTIFY: u64 = 8;
pub const SYS_SHM_CREATE: u64 = 9;
pub const SYS_SHM_MAP: u64 = 10;
pub const SYS_CAP_MINT: u64 = 11;
pub const SYS_SPAWN: u64 = 12;          // Запуск ELF-процесса из initrd
pub const SYS_WAIT_CRASH: u64 = 13;     // Проверка упавших процессов (Watchdog)
pub const SYS_IO_IN8: u64 = 14;         // Чтение байта из порта ввода-вывода (для драйверов)
pub const SYS_GET_INITRD: u64 = 15;     // Получение размера и маппинг initrd (для VFS)
pub const SYS_KBD_PUSH: u64 = 16;       // Передача символа от kbd_drv в буфер ввода
pub const SYS_KBD_POP: u64 = 17;        // Чтение символа консолью shell
pub const SYS_GET_PROCS: u64 = 18;      // Получение списка активных процессов (для ps)
pub const SYS_KILL_SERVICE: u64 = 19;   // Имитация сбоя сервиса (для crash_test)
pub const SYS_IO_OUT8: u64 = 20;
pub const SYS_DMA_ALLOC: u64 = 21;
pub const SYS_PCI_VIRTIO_NET: u64 = 22;
pub const SYS_IO_IN16: u64 = 23;
pub const SYS_IO_OUT16: u64 = 24;
pub const SYS_IO_IN32: u64 = 25;
pub const SYS_IO_OUT32: u64 = 26;
pub const SYS_CAP_DROP: u64 = 27;


// Права доступа для Capabilities
pub const CAP_RIGHT_READ: u8 = 1 << 0;
pub const CAP_RIGHT_WRITE: u8 = 1 << 1;
pub const CAP_RIGHT_CALL: u8 = 1 << 2;
pub const CAP_RIGHT_GRANT: u8 = 1 << 3;
pub const CAP_RIGHT_ALL: u8 = 0x0F;

// Теги протокола VFS
pub const VFS_TAG_LIST: u64 = 1;
pub const VFS_TAG_READ: u64 = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IpcMessage {
    pub tag: u64,
    pub arg1: u64,
    pub arg2: u64,
    pub arg3: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FramebufferInfo {
    pub addr: u64,
    pub size: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub is_bgr: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryRegionKind {
    Usable,
    Reserved,
    AcpiReclaimable,
    Bootloader,
    Kernel,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MemoryRegion {
    pub start: u64,
    pub len: u64,
    pub kind: MemoryRegionKind,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct BootInfo {
    pub phys_mem_offset: u64,
    pub framebuffer: FramebufferInfo,
    pub memory_map_addr: u64,
    pub memory_map_len: usize,
    pub rsdp_addr: u64,
    pub initrd_addr: u64,
    pub initrd_len: usize,
}
