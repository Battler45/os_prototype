#![no_std]
#![no_main]

use core::panic::PanicInfo;
use libos::{io_in8, kbd_push, sys_yield};

fn scancode_to_ascii(sc: u8, shift: bool) -> Option<u8> {
    if shift {
        match sc {
            0x02 => Some(b'!'), 0x03 => Some(b'@'), 0x04 => Some(b'#'), 0x05 => Some(b'$'),
            0x06 => Some(b'%'), 0x07 => Some(b'^'), 0x08 => Some(b'&'), 0x09 => Some(b'*'),
            0x0A => Some(b'('), 0x0B => Some(b')'), 0x0C => Some(b'_'), 0x0E => Some(0x08),
            0x10 => Some(b'Q'), 0x11 => Some(b'W'), 0x12 => Some(b'E'), 0x13 => Some(b'R'),
            0x14 => Some(b'T'), 0x15 => Some(b'Y'), 0x16 => Some(b'U'), 0x17 => Some(b'I'),
            0x18 => Some(b'O'), 0x19 => Some(b'P'), 0x1C => Some(b'\n'),
            0x1E => Some(b'A'), 0x1F => Some(b'S'), 0x20 => Some(b'D'), 0x21 => Some(b'F'),
            0x22 => Some(b'G'), 0x23 => Some(b'H'), 0x24 => Some(b'J'), 0x25 => Some(b'K'),
            0x26 => Some(b'L'), 0x2C => Some(b'Z'), 0x2D => Some(b'X'), 0x2E => Some(b'C'),
            0x2F => Some(b'V'), 0x30 => Some(b'B'), 0x31 => Some(b'N'), 0x32 => Some(b'M'),
            0x34 => Some(b'>'), 0x35 => Some(b'?'), 0x39 => Some(b' '),
            _ => None,
        }
    } else {
        match sc {
            0x02 => Some(b'1'), 0x03 => Some(b'2'), 0x04 => Some(b'3'), 0x05 => Some(b'4'),
            0x06 => Some(b'5'), 0x07 => Some(b'6'), 0x08 => Some(b'7'), 0x09 => Some(b'8'),
            0x0A => Some(b'9'), 0x0B => Some(b'0'), 0x0C => Some(b'-'), 0x0E => Some(0x08),
            0x10 => Some(b'q'), 0x11 => Some(b'w'), 0x12 => Some(b'e'), 0x13 => Some(b'r'),
            0x14 => Some(b't'), 0x15 => Some(b'y'), 0x16 => Some(b'u'), 0x17 => Some(b'i'),
            0x18 => Some(b'o'), 0x19 => Some(b'p'), 0x1C => Some(b'\n'),
            0x1E => Some(b'a'), 0x1F => Some(b's'), 0x20 => Some(b'd'), 0x21 => Some(b'f'),
            0x22 => Some(b'g'), 0x23 => Some(b'h'), 0x24 => Some(b'j'), 0x25 => Some(b'k'),
            0x26 => Some(b'l'), 0x2C => Some(b'z'), 0x2D => Some(b'x'), 0x2E => Some(b'c'),
            0x2F => Some(b'v'), 0x30 => Some(b'b'), 0x31 => Some(b'n'), 0x32 => Some(b'm'),
            0x34 => Some(b'.'), 0x35 => Some(b'/'), 0x39 => Some(b' '),
            _ => None,
        }
    }
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    let mut shift_pressed = false;

    loop {
        let status = io_in8(0x64);
        if (status & 1) != 0 {
            let scancode = io_in8(0x60);
            // Игнорируем данные от мыши (бит 5 регистра статуса)
            if (status & 0x20) == 0 {
                match scancode {
                    0x2A | 0x36 => shift_pressed = true,  // Нажат Left или Right Shift
                    0xAA | 0xB6 => shift_pressed = false, // Отпущен Left или Right Shift
                    sc if (sc & 0x80) == 0 => {
                        if let Some(ch) = scancode_to_ascii(sc, shift_pressed) {
                            kbd_push(ch);
                        }
                    }
                    _ => {}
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
