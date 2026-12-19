use common::FramebufferInfo;
use noto_sans_mono_bitmap::{get_raster, get_raster_width, FontWeight, RasterHeight};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

const FONT_HEIGHT: RasterHeight = RasterHeight::Size16;
const CHAR_WIDTH: usize = get_raster_width(FontWeight::Regular, FONT_HEIGHT);
const LINE_HEIGHT: usize = 18;
const PADDING: usize = 16;
const BG_COLOR: u32 = 0x00_12_15_1C;

pub struct FbConsole {
    fb_virt: *mut u32,
    width: usize,
    height: usize,
    stride: usize,
    cursor_x: usize,
    cursor_y: usize,
}

unsafe impl Send for FbConsole {}

impl FbConsole {
    pub const fn empty() -> Self {
        Self {
            fb_virt: core::ptr::null_mut(),
            width: 0,
            height: 0,
            stride: 0,
            cursor_x: PADDING,
            cursor_y: PADDING,
        }
    }

    pub fn init(&mut self, fb: &FramebufferInfo, phys_offset: u64) {
        self.fb_virt = (fb.addr + phys_offset) as *mut u32;
        self.width = fb.width;
        self.height = fb.height;
        self.stride = fb.stride;
        self.clear();
    }

    pub fn clear(&mut self) {
        if self.fb_virt.is_null() {
            return;
        }
        for y in 0..self.height {
            for x in 0..self.width {
                unsafe {
                    self.fb_virt.add(y * self.stride + x).write_volatile(BG_COLOR);
                }
            }
        }
        self.cursor_x = PADDING;
        self.cursor_y = PADDING;
    }

    fn newline(&mut self) {
        self.cursor_x = PADDING;
        self.cursor_y += LINE_HEIGHT;
        if self.cursor_y + LINE_HEIGHT >= self.height {
            self.clear();
        }
    }

    fn erase_prev_char(&mut self) {
        if self.cursor_x < PADDING + CHAR_WIDTH {
            return;
        }
        self.cursor_x -= CHAR_WIDTH;
        for dy in 0..LINE_HEIGHT {
            for dx in 0..CHAR_WIDTH {
                unsafe {
                    self.fb_virt
                        .add((self.cursor_y + dy) * self.stride + (self.cursor_x + dx))
                        .write_volatile(BG_COLOR);
                }
            }
        }
    }

    pub fn write_str(&mut self, s: &str, color: u32) {
        if self.fb_virt.is_null() {
            return;
        }
        for ch in s.chars() {
            match ch {
                '\r' => continue,
                '\n' => {
                    self.newline();
                    continue;
                }
                '\x08' => {
                    self.erase_prev_char();
                    continue;
                }
                _ => {}
            }

            if self.cursor_x + CHAR_WIDTH + PADDING >= self.width {
                self.newline();
            }

            let raster = get_raster(ch, FontWeight::Regular, FONT_HEIGHT)
                .unwrap_or_else(|| get_raster('?', FontWeight::Regular, FONT_HEIGHT).unwrap());

            for (row_idx, row) in raster.raster().iter().enumerate() {
                for (col_idx, &intensity) in row.iter().enumerate() {
                    if intensity > 40 {
                        let px = self.cursor_x + col_idx;
                        let py = self.cursor_y + row_idx;
                        if px < self.width && py < self.height {
                            unsafe {
                                self.fb_virt.add(py * self.stride + px).write_volatile(color);
                            }
                        }
                    }
                }
            }
            self.cursor_x += CHAR_WIDTH;
        }
    }
}

pub static FB_CONSOLE: Mutex<FbConsole> = Mutex::new(FbConsole::empty());

pub fn print_colored(s: &str, color: u32) {
    without_interrupts(|| {
        FB_CONSOLE.lock().write_str(s, color);
    });
}
