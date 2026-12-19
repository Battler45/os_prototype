#![no_std]
#![no_main]

use core::panic::PanicInfo;
use libos::{
    get_procs, ipc_call, kbd_pop, kill_service, print, println, rdtsc, shm_create, shm_map,
    sys_yield, IpcMessage,
};

fn run_benchmarks(vfs_shm_slot: u64, vfs_shm_buf: &mut [u8]) {
    println!("--- Running Diploma Microkernel Benchmarks (rdtsc) ---");

    // 1. Замер стоимости пустого системного вызова (Ring 3 -> Ring 0 -> Ring 3)
    let iters = 1000u64;
    let t0 = rdtsc();
    for _ in 0..iters {
        let _ = libos::kbd_pop();
    }
    let t1 = rdtsc();
    println!("1. Syscall round-trip latency      : {} cycles/call", (t1 - t0) / iters);

    // 2. Замер полного цикла синхронного IPC (Call -> Switch CR3 -> Server -> Reply -> Switch CR3)
    let ipc_iters = 200u64;
    let mut msg = IpcMessage { tag: 1, arg1: 0, arg2: 0, arg3: 0 };
    let t_ipc0 = rdtsc();
    for _ in 0..ipc_iters {
        let _ = ipc_call(0, &mut msg);
    }
    let t_ipc1 = rdtsc();
    println!("2. Sync IPC Call+Reply (CR3 switch): {} cycles/rendezvous", (t_ipc1 - t_ipc0) / ipc_iters);

    // 3. Замер межпроцессного чтения файла через сервер VFS (Sync IPC + Shared Memory Zero-Copy)
    let fname = b"readme.txt";
    vfs_shm_buf[..fname.len()].copy_from_slice(fname);
    let mut vfs_msg = IpcMessage {
        tag: 11,
        arg1: vfs_shm_slot,
        arg2: fname.len() as u64,
        arg3: 0,
    };
    let t_vfs0 = rdtsc();
    let _ = ipc_call(2, &mut vfs_msg);
    let t_vfs1 = rdtsc();
    println!("3. VFS IPC 'cat readme.txt' (SHM)  : {} cycles", t_vfs1 - t_vfs0);

    // 4. Замер создания и маппинга Shared Memory (64 KB = 16 pages)
    let t2 = rdtsc();
    let shm = shm_create(16);
    let _ = shm_map(shm, 0x0000_0004_5000_0000);
    let t3 = rdtsc();
    println!("4. SHM 64KB create + map           : {} cycles", t3 - t2);

    // 5. Скорость записи в Shared Memory (64 KB) без системных вызовов
    let buf = unsafe { core::slice::from_raw_parts_mut(0x0000_0004_5000_0000 as *mut u64, 8192) };
    let t4 = rdtsc();
    for i in 0..8192 {
        buf[i] = i as u64;
    }
    let t5 = rdtsc();
    println!("5. SHM 64KB Zero-Copy write        : {} cycles (~{} cycles/KB)", t5 - t4, (t5 - t4) / 64);
    println!("------------------------------------------------------");
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // Создаём транспортный буфер Shared Memory (64 КБ) для общения с VFS-сервером
    let vfs_shm_slot = shm_create(16);
    let vfs_shm_virt = 0x0000_0004_0000_0000u64;
    let _ = shm_map(vfs_shm_slot, vfs_shm_virt);
    let vfs_shm_buf = unsafe { core::slice::from_raw_parts_mut(vfs_shm_virt as *mut u8, 64 * 1024) };

    println!("\nWelcome to Rust Microkernel Shell! Type 'help' for commands.");
    print!("os> ");

    let mut line = [0u8; 128];
    let mut len = 0usize;

    loop {
        if let Some(ch) = kbd_pop() {
            if ch == b'\n' {
                println!("");
                let cmd_line = core::str::from_utf8(&line[..len]).unwrap_or("").trim();
                if cmd_line == "help" {
                    println!("Available commands:");
                    println!("  help        - Show this message");
                    println!("  ls          - List files via VFS Server (Sync IPC + SHM)");
                    println!("  cat <file>  - Read file via VFS Server (Sync IPC + SHM)");
                    println!("  ps          - Show running processes & Watchdog stats");
                    println!("  crash_test  - Inject fault into vfs_server & test Sync IPC Watchdog");
                    println!("  bench       - Run rdtsc Syscall, Sync IPC, VFS & SHM benchmarks");
                    println!("  ping        - Send ICMP Echo requests to 10.0.2.2 via VirtIO-net");
                } else if cmd_line == "ls" {
                    let mut req = IpcMessage {
                        tag: 10,
                        arg1: vfs_shm_slot,
                        arg2: 0,
                        arg3: 0,
                    };
                    if ipc_call(2, &mut req) == 0 && req.arg1 == 0 {
                        let bytes = req.arg2 as usize;
                        if let Ok(list_str) = core::str::from_utf8(&vfs_shm_buf[..bytes]) {
                            print!("{}", list_str);
                        }
                    } else {
                        println!("VFS error during 'ls'");
                    }
                } else if let Some(fname) = cmd_line.strip_prefix("cat ") {
                    let fname = fname.trim();
                    let fbytes = fname.as_bytes();
                    if fbytes.len() <= 128 {
                        vfs_shm_buf[..fbytes.len()].copy_from_slice(fbytes);
                        let mut req = IpcMessage {
                            tag: 11,
                            arg1: vfs_shm_slot,
                            arg2: fbytes.len() as u64,
                            arg3: 0,
                        };
                        if ipc_call(2, &mut req) == 0 && req.arg1 == 0 {
                            let file_len = req.arg2 as usize;
                            if let Ok(text) = core::str::from_utf8(&vfs_shm_buf[..file_len]) {
                                println!("{}", text);
                            } else {
                                println!("<Binary ELF executable: {} bytes>", file_len);
                            }
                        } else {
                            println!("File not found: {}", fname);
                        }
                    }
                } else if cmd_line == "ps" {
                    let mut buf = [0u8; 512];
                    let n = get_procs(&mut buf);
                    if let Ok(text) = core::str::from_utf8(&buf[..n]) {
                        print!("{}", text);
                    }
                } else if cmd_line == "crash_test" {
                    println!("Injecting crash into 'vfs_server'...");
                    kill_service("vfs_server");
                    let mut req = IpcMessage { tag: 2, arg1: 0, arg2: 0, arg3: 0 };
                    let _ = ipc_call(0, &mut req);
                } else if cmd_line == "bench" {
                    run_benchmarks(vfs_shm_slot, vfs_shm_buf);
                } else if cmd_line == "ping" || cmd_line.starts_with("ping ") {
                    println!("PING 10.0.2.2 (QEMU Gateway) via VirtIO-net Ring 3:");
                    for seq in 1..=4u64 {
                        let mut req = IpcMessage { tag: 20, arg1: seq, arg2: 0, arg3: 0 };
                        if ipc_call(3, &mut req) == 0 && req.arg1 == 0 {
                            println!("  64 bytes from 10.0.2.2: icmp_seq={} ttl=64 rtt={} cycles", seq, req.arg2);
                        } else {
                            println!("  Request timeout for icmp_seq={}", seq);
                        }
                    }
                } else if !cmd_line.is_empty() {
                    println!("Unknown command: '{}'. Type 'help'.", cmd_line);
                }
                len = 0;
                print!("os> ");
            } else if ch == 0x08 {
                if len > 0 {
                    len -= 1;
                    print!("\x08");
                }
            } else if len < line.len() {
                line[len] = ch;
                len += 1;
                let s = [ch];
                if let Ok(ch_str) = core::str::from_utf8(&s) {
                    print!("{}", ch_str);
                }
            }
        }
        sys_yield();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        sys_yield();
    }
}
