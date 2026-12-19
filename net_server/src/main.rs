#![no_std]
#![no_main]

use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};
use libos::{
    dma_alloc, ipc_recv, ipc_reply, notify, pci_find_virtio_net, println, rdtsc, sys_yield,
    IpcMessage,
};

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C, align(2))]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; 256],
}

#[repr(C, align(4))]
#[derive(Clone, Copy)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C, align(4))]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; 256],
}

#[repr(C, packed)]
struct VirtioNetHdr {
    flags: u8,
    gso_type: u8,
    hdr_len: u16,
    gso_size: u16,
    csum_start: u16,
    csum_offset: u16,
    num_buffers: u16,
}

fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        let word = u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        sum = sum.wrapping_add(word);
        i += 2;
    }
    if i < data.len() {
        sum = sum.wrapping_add((data[i] as u32) << 8);
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mmio_base = 0x0000_0005_0020_0000u64;
    let pci_info = pci_find_virtio_net(mmio_base);
    if (pci_info & 0xFFFF) == 0 {
        println!("[net_server] VirtIO-net MMIO device not found!");
        notify(1, 1);
        loop { sys_yield(); }
    }

    let common_off = ((pci_info >> 16) & 0xFFFF) as u64;
    let notify_off = ((pci_info >> 32) & 0xFFFF) as u64;
    let dev_off = ((pci_info >> 48) & 0xFFFF) as u64;

    let common = (mmio_base + common_off) as *mut u8;
    let notify_base = (mmio_base + notify_off) as *mut u16;
    let dev_cfg = (mmio_base + dev_off) as *const u8;


    let mut mac = [0u8; 6];
    unsafe {
        write_volatile(common.add(0x14), 0); // Reset
        write_volatile(common.add(0x14), 1); // ACKNOWLEDGE
        write_volatile(common.add(0x14), 1 | 2); // DRIVER

        // Согласовываем VIRTIO_F_VERSION_1 (бит 32)
        write_volatile(common.add(0x08) as *mut u32, 1);
        write_volatile(common.add(0x0C) as *mut u32, 1);

        write_volatile(common.add(0x14), 1 | 2 | 8); // FEATURES_OK

        for i in 0..6 {
            mac[i] = read_volatile(dev_cfg.add(i));
        }
    }

    let rx_virt = 0x0000_0005_0000_0000u64;
    let tx_virt = 0x0000_0005_0010_0000u64;
    let rx_phys = dma_alloc(4, rx_virt);
    let tx_phys = dma_alloc(4, tx_virt);

    let rx_desc = rx_virt as *mut VirtqDesc;
    let rx_avail = (rx_virt + 0x1000) as *mut VirtqAvail;
    let rx_used = (rx_virt + 0x2000) as *mut VirtqUsed;
    let rx_pkt_virt = (rx_virt + 0x3000) as *mut u8;
    let rx_pkt_phys = rx_phys + 0x3000;

    let tx_desc = tx_virt as *mut VirtqDesc;
    let tx_avail = (tx_virt + 0x1000) as *mut VirtqAvail;
    let _tx_used = (tx_virt + 0x2000) as *mut VirtqUsed;
    let tx_pkt_virt = (tx_virt + 0x3000) as *mut u8;
    let tx_pkt_phys = tx_phys + 0x3000;

    let (rx_qsize, rx_notify_off, tx_qsize, tx_notify_off) = unsafe {
        // Queue 0 (RX)
        write_volatile(common.add(0x16) as *mut u16, 0);
        let rqs = read_volatile(common.add(0x18) as *const u16) as usize;
        let rno = read_volatile(common.add(0x1E) as *const u16) as usize;
        write_volatile(common.add(0x20) as *mut u64, rx_phys);
        write_volatile(common.add(0x28) as *mut u64, rx_phys + 0x1000);
        write_volatile(common.add(0x30) as *mut u64, rx_phys + 0x2000);
        write_volatile(common.add(0x1C) as *mut u16, 1);

        // Queue 1 (TX)
        write_volatile(common.add(0x16) as *mut u16, 1);
        let tqs = read_volatile(common.add(0x18) as *const u16) as usize;
        let tno = read_volatile(common.add(0x1E) as *const u16) as usize;
        write_volatile(common.add(0x20) as *mut u64, tx_phys);
        write_volatile(common.add(0x28) as *mut u64, tx_phys + 0x1000);
        write_volatile(common.add(0x30) as *mut u64, tx_phys + 0x2000);
        write_volatile(common.add(0x1C) as *mut u16, 1);

        for i in 0..8usize {
            write_volatile(
                rx_desc.add(i),
                VirtqDesc {
                    addr: rx_pkt_phys,
                    len: 1524,
                    flags: 2,
                    next: 0,
                },
            );
            (*rx_avail).ring[i] = i as u16;
        }
        fence(Ordering::SeqCst);
        write_volatile(&mut (*rx_avail).idx, 8);

        // DRIVER_OK (1 | 2 | 8 | 4 = 15)
        write_volatile(common.add(0x14), 15);
        fence(Ordering::SeqCst);
        write_volatile(notify_base.add(rno * 2), 0);
        (rqs, rno, tqs, tno)
    };

    println!(
        "[net_server] VirtIO-net MMIO ready (MAC={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}) in Ring 3.",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    notify(1, 1);

    let my_ip = [10u8, 0, 2, 15];
    let gw_ip = [10u8, 0, 2, 2];
    let mut gw_mac = [0xFFu8; 6];
    let mut tx_idx: u16 = 0;
    let mut rx_avail_idx: u16 = 8;
    let mut rx_last_used: u16 = 0;

    let send_frame = |tx_idx: &mut u16, frame: &[u8]| unsafe {
        let hdr_size = core::mem::size_of::<VirtioNetHdr>();
        let padded_len = core::cmp::max(frame.len(), 60);
        core::ptr::write_bytes(tx_pkt_virt, 0, hdr_size + padded_len);
        core::ptr::copy_nonoverlapping(frame.as_ptr(), tx_pkt_virt.add(hdr_size), frame.len());

        let desc_slot = (*tx_idx as usize) % tx_qsize;
        write_volatile(
            tx_desc.add(desc_slot),
            VirtqDesc {
                addr: tx_pkt_phys,
                len: (hdr_size + padded_len) as u32,
                flags: 0,
                next: 0,
            },
        );
        (*tx_avail).ring[desc_slot] = desc_slot as u16;
        fence(Ordering::SeqCst);
        *tx_idx = tx_idx.wrapping_add(1);
        write_volatile(&mut (*tx_avail).idx, *tx_idx);
        fence(Ordering::SeqCst);
        write_volatile(notify_base.add(tx_notify_off * 2), 1);
    };

    let mut msg = IpcMessage::default();
    loop {
        if ipc_recv(3, &mut msg) == 0 {
            if msg.tag == 20 {
                let seq = msg.arg1 as u16;
                let t_start = rdtsc();

                if gw_mac == [0xFF; 6] {
                    let mut arp = [0u8; 42];
                    arp[0..6].copy_from_slice(&[0xFF; 6]);
                    arp[6..12].copy_from_slice(&mac);
                    arp[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
                    arp[14..16].copy_from_slice(&1u16.to_be_bytes());
                    arp[16..18].copy_from_slice(&0x0800u16.to_be_bytes());
                    arp[18] = 6;
                    arp[19] = 4;
                    arp[20..22].copy_from_slice(&1u16.to_be_bytes());
                    arp[22..28].copy_from_slice(&mac);
                    arp[28..32].copy_from_slice(&my_ip);
                    arp[38..42].copy_from_slice(&gw_ip);
                    send_frame(&mut tx_idx, &arp);

                    for _ in 0..30_000 {
                        let u_idx = unsafe { read_volatile(&(*rx_used).idx) };
                        if u_idx != rx_last_used {
                            let ring_elem = unsafe { read_volatile(&(*rx_used).ring[(rx_last_used as usize) % rx_qsize]) };
                            rx_last_used = rx_last_used.wrapping_add(1);
                            let hdr_size = core::mem::size_of::<VirtioNetHdr>();
                            let eth_type = unsafe {
                                u16::from_be_bytes([
                                    *rx_pkt_virt.add(hdr_size + 12),
                                    *rx_pkt_virt.add(hdr_size + 13),
                                ])
                            };
                            if eth_type == 0x0806 {
                                for k in 0..6 {
                                    gw_mac[k] = unsafe { *rx_pkt_virt.add(hdr_size + 22 + k) };
                                }
                            }
                            unsafe {
                                (*rx_avail).ring[(rx_avail_idx as usize) % rx_qsize] = ring_elem.id as u16;
                                rx_avail_idx = rx_avail_idx.wrapping_add(1);
                                fence(Ordering::SeqCst);
                                write_volatile(&mut (*rx_avail).idx, rx_avail_idx);
                                write_volatile(notify_base.add(rx_notify_off * 2), 0);
                            }
                            if gw_mac != [0xFF; 6] {
                                break;
                            }
                        }
                        for _ in 0..10 {
                            sys_yield();
                        }
                        sys_yield();
                    }
                    if gw_mac == [0xFF; 6] {
                        gw_mac = [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02];
                    }
                }

                let mut pkt = [0u8; 42];
                pkt[0..6].copy_from_slice(&gw_mac);
                pkt[6..12].copy_from_slice(&mac);
                pkt[12..14].copy_from_slice(&0x0800u16.to_be_bytes());

                pkt[14] = 0x45;
                pkt[16..18].copy_from_slice(&28u16.to_be_bytes());
                pkt[18..20].copy_from_slice(&seq.to_be_bytes());
                pkt[22] = 64;
                pkt[23] = 1;
                pkt[26..30].copy_from_slice(&my_ip);
                pkt[30..34].copy_from_slice(&gw_ip);
                let ip_csum = internet_checksum(&pkt[14..34]);
                pkt[24..26].copy_from_slice(&ip_csum.to_be_bytes());

                pkt[34] = 8;
                pkt[38..40].copy_from_slice(&0x1234u16.to_be_bytes());
                pkt[40..42].copy_from_slice(&seq.to_be_bytes());
                let icmp_csum = internet_checksum(&pkt[34..42]);
                pkt[36..38].copy_from_slice(&icmp_csum.to_be_bytes());

                send_frame(&mut tx_idx, &pkt);

                let mut got_reply = false;
                    for _ in 0..40_000 {
                    let u_idx = unsafe { read_volatile(&(*rx_used).idx) };
                    if u_idx != rx_last_used {
                        let ring_elem = unsafe { read_volatile(&(*rx_used).ring[(rx_last_used as usize) % rx_qsize]) };
                        rx_last_used = rx_last_used.wrapping_add(1);
                        let hdr_size = core::mem::size_of::<VirtioNetHdr>();
                        let eth_type = unsafe {
                            u16::from_be_bytes([
                                *rx_pkt_virt.add(hdr_size + 12),
                                *rx_pkt_virt.add(hdr_size + 13),
                            ])
                        };
                        let proto = unsafe { *rx_pkt_virt.add(hdr_size + 23) };
                        let icmp_type = unsafe { *rx_pkt_virt.add(hdr_size + 34) };
                        if eth_type == 0x0800 && proto == 1 && icmp_type == 0 {
                            got_reply = true;
                        }
                        unsafe {
                            (*rx_avail).ring[(rx_avail_idx as usize) % rx_qsize] = ring_elem.id as u16;
                            rx_avail_idx = rx_avail_idx.wrapping_add(1);
                            fence(Ordering::SeqCst);
                            write_volatile(&mut (*rx_avail).idx, rx_avail_idx);
                            write_volatile(notify_base.add(rx_notify_off * 2), 0);
                        }
                        if got_reply {
                            break;
                        }
                    }
                    for _ in 0..10 {
                        sys_yield();
                    }   
                    sys_yield();
                }

                let t_end = rdtsc();
                msg.arg1 = if got_reply { 0 } else { 1 };
                msg.arg2 = t_end.saturating_sub(t_start);
            }
            ipc_reply(3, &msg);
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        sys_yield();
    }
}

