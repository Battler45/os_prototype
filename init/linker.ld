ENTRY(_start)
SECTIONS {
    . = 0x400000;
    .text ALIGN(4096) : { *(.text .text.*) }
    .rodata ALIGN(4096) : { *(.rodata .rodata.* .data.rel.ro .data.rel.ro.*) }
    .data ALIGN(4096) : { *(.data .data.*) }
    .bss ALIGN(4096) : { *(COMMON) *(.bss .bss.*) }
    /DISCARD/ : { *(.eh_frame*) *(.note*) }
}
