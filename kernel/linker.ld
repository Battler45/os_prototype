ENTRY(kernel_main)

KERNEL_VIRT_BASE = 0xffffffff80000000;

SECTIONS {
    . = KERNEL_VIRT_BASE;

    .text ALIGN(4096) : {
        *(.text .text.*)
    }

    .rodata ALIGN(4096) : {
        *(.rodata .rodata.*)
    }

    .data ALIGN(4096) : {
        *(.data .data.*)
    }

    .bss ALIGN(4096) : {
        *(COMMON)
        *(.bss .bss.*)
    }

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note*)
    }
}
