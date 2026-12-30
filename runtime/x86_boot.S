/* Multiboot2 entry: GRUB starts us in 32-bit mode; switch to 64-bit and call kmain. */
.section .multiboot, "a"
.align 8
header:
    .long 0xE85250D6, 0, header_end - header
    .long -(0xE85250D6 + 0 + (header_end - header))
    /* A text screen is fine where there is one; otherwise (UEFI) any picture screen. */
    .short 4, 1
    .long 12, 2, 0
    .short 5, 1
    .long 20, 1280, 800, 32, 0
    .short 0, 0
    .long 8
header_end:

/* Where GRUB left its notes about the machine. */
.section .data
.align 4
.global py_boot_info
py_boot_info: .long 0

/* Outside the collector's roots: page table entries look like heap pointers. */
.section .pagetables, "aw", @nobits
.align 4096
pml4: .skip 4096
pdpt: .skip 4096
pd:   .skip 16384

.section .bss
.align 16
.global py_stack
py_stack: .skip 1048576
stack_top:

.section .rodata
.align 8
gdt:
    .quad 0
    .quad 0x00209A0000000000
gdt_ptr:
    .short gdt_ptr - gdt - 1
    .long gdt

.section .text
.code32
.global _start
_start:
    cli
    movl %ebx, py_boot_info
    movl $stack_top, %esp
    /* A CPU without 64-bit mode would reset here, so say why instead. */
    movl $0x80000000, %eax
    cpuid
    cmpl $0x80000001, %eax
    jb no_long_mode
    movl $0x80000001, %eax
    cpuid
    testl $0x20000000, %edx
    jz no_long_mode
    xorl %eax, %eax
    movl $pml4, %edi
    movl $6144, %ecx
    cld
    rep stosl
    movl $pdpt + 3, pml4
    movl $pd + 3, pdpt
    movl $pd + 4099, pdpt + 8
    movl $pd + 8195, pdpt + 16
    movl $pd + 12291, pdpt + 24
    xorl %ecx, %ecx
1:  movl %ecx, %eax
    shll $21, %eax
    orl $0x83, %eax
    cmpl $1536, %ecx
    jb 3f
    orl $0x18, %eax
3:  movl %eax, pd(,%ecx,8)
    incl %ecx
    cmpl $2048, %ecx
    jne 1b
    movl $pml4, %eax
    movl %eax, %cr3
    movl %cr4, %eax
    orl $0x620, %eax
    movl %eax, %cr4
    movl $0xC0000080, %ecx
    rdmsr
    orl $0x100, %eax
    wrmsr
    movl %cr0, %eax
    andl $0xFFFFFFFB, %eax
    orl $0x80000002, %eax
    movl %eax, %cr0
    lgdt gdt_ptr
    ljmp $8, $long_mode

no_long_mode:
    movl $message, %esi
    movl $0xB8000, %edi
    movb $0x0F, %ah
4:  lodsb
    testb %al, %al
    jz 5f
    stosw
    jmp 4b
5:  hlt
    jmp 5b
message:
    .asciz "ospy: this CPU has no 64-bit mode. In VirtualBox set the VM version to Other/Unknown (64-bit)."

.code64
long_mode:
    xorl %eax, %eax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    call kmain
2:  hlt
    jmp 2b

/* int py_setjmp(Ctx) / py_longjmp(Ctx) / py_start_ctx(Ctx, entry, stack_top) */
.global py_setjmp, py_longjmp, py_start_ctx
py_setjmp:
    movq %rbx, 0(%rdi)
    movq %rbp, 8(%rdi)
    movq %r12, 16(%rdi)
    movq %r13, 24(%rdi)
    movq %r14, 32(%rdi)
    movq %r15, 40(%rdi)
    leaq 8(%rsp), %rdx
    movq %rdx, 48(%rdi)
    movq (%rsp), %rdx
    movq %rdx, 56(%rdi)
    xorl %eax, %eax
    ret
py_longjmp:
    movq 0(%rdi), %rbx
    movq 8(%rdi), %rbp
    movq 16(%rdi), %r12
    movq 24(%rdi), %r13
    movq 32(%rdi), %r14
    movq 40(%rdi), %r15
    movq 48(%rdi), %rsp
    movl $1, %eax
    jmpq *56(%rdi)
py_start_ctx:
    subq $8, %rdx
    movq %rdx, 48(%rdi)
    movq %rsi, 56(%rdi)
    ret
