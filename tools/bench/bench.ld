MEMORY { ROM (rx) : ORIGIN = 0x00000000, LENGTH = 4M  RAM (rw) : ORIGIN = 0x20000000, LENGTH = 4M }
SECTIONS { .text : { KEEP(*(.vec)) *(.text*) *(.rodata*) . = ALIGN(4); } > ROM
 .ARM.exidx : { *(.ARM.exidx*) } > ROM  _sidata = LOADADDR(.data);
 .data : { _sdata = .; *(.data*) . = ALIGN(4); _edata = .; } > RAM AT > ROM
 .bss : { _sbss = .; *(.bss*) *(COMMON) . = ALIGN(4); _ebss = .; } > RAM
 .stack (NOLOAD) : { . = ALIGN(8); _stack_bottom = .; . = . + 32768; _stack_top = .; } > RAM  end = .; }
