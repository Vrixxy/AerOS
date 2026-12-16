# Fills the 256 MiB window with a PROT_NONE mapping, then uses the big area.
.intel_syntax noprefix
.globl _start
.macro sys3 nr
  mov eax, \nr
  syscall
.endm
_start:
  mov r13d, 1
  # 198 MiB of nothing: less than 2 MiB of the window is left
  xor edi, edi
  mov esi, 50688*4096
  xor edx, edx
  mov r10d, 0x22
  mov r8, -1
  xor r9d, r9d
  sys3 9
  cmp rax, -4096
  ja fail
  # 36 MiB and one page
  inc r13d
  xor edi, edi
  mov esi, 36*1024*1024+4096
  mov edx, 3
  mov r10d, 0x22
  mov r8, -1
  xor r9d, r9d
  sys3 9
  cmp rax, -4096
  ja fail
  mov rbx, rax
  test ebx, 0x1fffff
  jnz fail
  # the first 16 chunks: zero, then each remembers its address
  inc r13d
  xor ecx, ecx
1: cmp qword ptr [rbx+rcx], 0
  jne fail
  lea rdx, [rbx+rcx]
  mov [rbx+rcx], rdx
  mov [rbx+rcx+0x1ffff8], rdx
  add rcx, 0x200000
  cmp rcx, 32*1024*1024
  jb 1b
  xor ecx, ecx
2: lea rdx, [rbx+rcx]
  cmp [rbx+rcx], rdx
  jne fail
  cmp [rbx+rcx+0x1ffff8], rdx
  jne fail
  add rcx, 0x200000
  cmp rcx, 32*1024*1024
  jb 2b
  # the kernel fills an untouched chunk (uname)
  inc r13d
  lea rdi, [rbx+34*1024*1024+0x1000]
  sys3 63
  test eax, eax
  jnz fail
  cmp byte ptr [rbx+34*1024*1024+0x1000], 0
  je fail
  # and refuses to write past the mapping
  inc r13d
  lea rdi, [rbx+40*1024*1024]
  sys3 63
  cmp eax, -14
  jne fail
  # the last page
  inc r13d
  mov dword ptr [rbx+36*1024*1024+0xffc], 7
  # madvise(DONTNEED) clears
  inc r13d
  mov rdi, rbx
  mov esi, 0x1000
  mov edx, 4
  sys3 28
  test eax, eax
  jnz fail
  cmp qword ptr [rbx], 0
  jne fail
  cmp [rbx+0x1ffff8], rbx
  jne fail
  # read-only, then writable again
  inc r13d
  mov rdi, rbx
  mov esi, 0x200000
  mov edx, 1
  sys3 10
  test eax, eax
  jnz fail
  mov rdi, rbx
  sys3 63
  cmp eax, -14
  jne fail
  mov rdi, rbx
  mov esi, 0x200000
  mov edx, 3
  sys3 10
  test eax, eax
  jnz fail
  mov dword ptr [rbx], 5
  # fork is refused
  inc r13d
  sys3 57
  test rax, rax
  js 3f
  jmp fail
3:
  # unmap the middle, then everything
  inc r13d
  lea rdi, [rbx+0x200000]
  mov esi, 0x400000
  sys3 11
  test eax, eax
  jnz fail
  lea rdi, [rbx+0x200000]
  sys3 63
  cmp eax, -14
  jne fail
  mov rdi, rbx
  mov esi, 36*1024*1024+4096
  sys3 11
  test eax, eax
  jnz fail
  # and again, left for exit to clean up
  inc r13d
  xor edi, edi
  mov esi, 8*1024*1024
  mov edx, 3
  mov r10d, 0x22
  mov r8, -1
  xor r9d, r9d
  sys3 9
  cmp rax, rbx
  jne fail
  cmp qword ptr [rax+0x400000], 0
  jne fail
  mov dword ptr [rax], 1
  mov r13d, 55
fail:
  mov edi, r13d
  sys3 60
