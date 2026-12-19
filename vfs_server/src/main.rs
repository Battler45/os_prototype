#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;
use libos::{
    cap_drop, ipc_recv, ipc_reply, map_initrd, notify, println, shm_map, sys_yield, IpcMessage,
};

struct ShmWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> ShmWriter<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }
}

impl<'a> Write for ShmWriter<'a> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.pos);
        let to_copy = core::cmp::min(bytes.len(), avail);
        self.buf[self.pos..self.pos + to_copy].copy_from_slice(&bytes[..to_copy]);
        self.pos += to_copy;
        Ok(())
    }
}

fn format_tar_list(tar_data: &[u8], out_buf: &mut [u8]) -> usize {
    let mut writer = ShmWriter::new(out_buf);
    let mut offset = 0;
    while offset + 512 <= tar_data.len() {
        let header = &tar_data[offset..offset + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let name_end = header[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = core::str::from_utf8(&header[..name_end])
            .unwrap_or("?")
            .trim_start_matches("./");
        let size_str = core::str::from_utf8(&header[124..135])
            .unwrap_or("0")
            .trim_matches('\0')
            .trim();
        let file_size = usize::from_str_radix(size_str, 8).unwrap_or(0);

        let _ = writeln!(writer, "  {:<18} {} bytes", name, file_size);
        let blocks = (file_size + 511) / 512;
        offset = offset + 512 + blocks * 512;
    }
    writer.pos
}

fn read_tar_file<'a>(tar_data: &'a [u8], target: &str) -> Option<&'a [u8]> {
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
        if name == target && data_start + file_size <= tar_data.len() {
            return Some(&tar_data[data_start..data_start + file_size]);
        }
        let blocks = (file_size + 511) / 512;
        offset = data_start + blocks * 512;
    }
    None
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let initrd_virt = 0x0000_0003_0000_0000u64;
    let len = map_initrd(initrd_virt);
    let initrd_slice = unsafe { core::slice::from_raw_parts(initrd_virt as *const u8, len) };

    println!("[vfs_server] Mounted initrd.tar ({} bytes) in Ring 3.", len);
    notify(1, 1);

    let shm_virt = 0x0000_0004_1000_0000u64;
    let mut msg = IpcMessage::default();

    loop {
        if ipc_recv(2, &mut msg) == 0 {
            let client_shm_slot = msg.arg1;
            if shm_map(client_shm_slot, shm_virt) != 0 {
                msg.arg1 = 1;
                msg.arg2 = 0;
                cap_drop(client_shm_slot, 0);
                ipc_reply(2, &msg);
                continue;
            }
            let shm_buf = unsafe { core::slice::from_raw_parts_mut(shm_virt as *mut u8, 64 * 1024) };

            match msg.tag {
                10 => {
                    let written = format_tar_list(initrd_slice, shm_buf);
                    msg.arg1 = 0;
                    msg.arg2 = written as u64;
                }
                11 => {
                    let name_len = core::cmp::min(msg.arg2 as usize, 128);
                    let mut name_buf = [0u8; 128];
                    name_buf[..name_len].copy_from_slice(&shm_buf[..name_len]);

                    if let Ok(fname) = core::str::from_utf8(&name_buf[..name_len]) {
                        if let Some(file_data) = read_tar_file(initrd_slice, fname) {
                            let copy_len = core::cmp::min(file_data.len(), shm_buf.len());
                            shm_buf[..copy_len].copy_from_slice(&file_data[..copy_len]);
                            msg.arg1 = 0;
                            msg.arg2 = copy_len as u64;
                        } else {
                            msg.arg1 = 2;
                            msg.arg2 = 0;
                        }
                    } else {
                        msg.arg1 = 3;
                        msg.arg2 = 0;
                    }
                }
                _ => {
                    msg.arg1 = u64::MAX;
                    msg.arg2 = 0;
                }
            }
            cap_drop(client_shm_slot, 0);
            ipc_reply(2, &msg);
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        sys_yield();
    }
}
