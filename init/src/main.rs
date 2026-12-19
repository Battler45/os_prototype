#![no_std]
#![no_main]

use core::panic::PanicInfo;
use libos::{ipc_recv, ipc_reply, println, spawn, sys_yield, wait_crash, wait_notify, IpcMessage};

#[no_mangle]
pub extern "C" fn _start() -> ! {
    println!("[init] Supervisor (PID 1) started. Spawning system services...");

    let pid_vfs = spawn("vfs_server");
    println!("[init] Spawned vfs_server (PID {})", pid_vfs);
    wait_notify(1);

    let pid_net = spawn("net_server");
    println!("[init] Spawned net_server (PID {})", pid_net);
    wait_notify(1);

    let pid_kbd = spawn("kbd_drv");
    println!("[init] Spawned kbd_drv (PID {})", pid_kbd);

    let pid_shell = spawn("shell");
    println!("[init] Spawned shell (PID {})", pid_shell);

    let mut msg = IpcMessage::default();
    loop {
        if ipc_recv(0, &mut msg) == 0 {
            match msg.tag {
                1 => {
                    msg.arg1 = msg.arg1.wrapping_add(1);
                    ipc_reply(0, &msg);
                }
                2 => {
                    let restarted_pid = wait_crash();
                    if restarted_pid != 0 {
                        println!(
                            "[watchdog] Detected crash in PID {} -> Service automatically respawned!",
                            restarted_pid
                        );
                        wait_notify(1);
                    }
                    msg.arg1 = restarted_pid;
                    ipc_reply(0, &msg);
                }
                _ => {
                    ipc_reply(0, &msg);
                }
            }
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        sys_yield();
    }
}
