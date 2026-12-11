//! Printing via the Win32 print dialog + GDI text output (Windows).
//! Pages are the Editor-view dump lines, paginated by font metrics;
//! the dialog's page range / selection / copies settings are honored.

// Fields are read only by the Windows backend below.
#[allow(dead_code)]
pub struct PrintJob {
    pub title: String,
    pub lines: Vec<String>,
    pub selection_lines: Option<Vec<String>>,
}

#[cfg(windows)]
mod win {
    use super::PrintJob;
    use std::ffi::c_void;

    type HWnd = *mut c_void;
    type Hdc = *mut c_void;
    type HObj = *mut c_void;

    #[repr(C)]
    struct PrintDlgW {
        l_struct_size: u32,
        hwnd_owner: HWnd,
        dev_mode: *mut c_void,
        dev_names: *mut c_void,
        dc: Hdc,
        flags: u32,
        from_page: u16,
        to_page: u16,
        min_page: u16,
        max_page: u16,
        copies: u16,
        instance: *mut c_void,
        cust_data: usize,
        print_hook: *mut c_void,
        setup_hook: *mut c_void,
        print_template_name: *const u16,
        setup_template_name: *const u16,
        print_template: *mut c_void,
        setup_template: *mut c_void,
    }

    #[repr(C)]
    struct DocInfoW {
        cb_size: i32,
        doc_name: *const u16,
        output: *const u16,
        datatype: *const u16,
        type_: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Size {
        cx: i32,
        cy: i32,
    }

    const PD_SELECTION: u32 = 0x0001;
    const PD_PAGENUMS: u32 = 0x0002;
    const PD_RETURNDC: u32 = 0x0100;
    const PD_COLLATE: u32 = 0x0010;

    const HORZRES: i32 = 8;
    const VERTRES: i32 = 10;
    const LOGPIXELSX: i32 = 88;
    const LOGPIXELSY: i32 = 91;

    #[link(name = "comdlg32")]
    extern "system" {
        fn PrintDlgW(p: *mut PrintDlgW) -> i32;
        fn CommDlgExtendedError() -> u32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strikeout: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face_name: *const u16,
        ) -> HObj;
        fn SelectObject(dc: Hdc, obj: HObj) -> HObj;
        fn DeleteObject(obj: HObj) -> i32;
        fn GetDeviceCaps(dc: Hdc, index: i32) -> i32;
        fn GetTextExtentPoint32W(dc: Hdc, text: *const u16, count: i32, size: *mut Size) -> i32;
        fn TextOutW(dc: Hdc, x: i32, y: i32, text: *const u16, count: i32) -> i32;
        fn StartDocW(dc: Hdc, info: *const DocInfoW) -> i32;
        fn StartPage(dc: Hdc) -> i32;
        fn EndPage(dc: Hdc) -> i32;
        fn EndDoc(dc: Hdc) -> i32;
        fn DeleteDC(dc: Hdc) -> i32;
    }

    pub fn run(job: &PrintJob) -> Result<(), String> {
        // Courier New 10pt at device DPI.
        let font_name: Vec<u16> = "Courier New\0".encode_utf16().collect();

        unsafe {
            // Probe DC (default printer) to compute pagination before
            // opening the dialog; fall back to a Letter-ish estimate.
            let probe = CreateDCW(std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null());
            let probe_lpp = if probe.is_null() {
                60
            } else {
                let font = make_font(probe, &font_name);
                let old = SelectObject(probe, font);
                let n = lines_per_page(probe);
                SelectObject(probe, old);
                DeleteObject(font);
                DeleteDC(probe);
                n
            };

            let all_pages = page_count(&job.lines, probe_lpp);
            let sel_pages = job
                .selection_lines
                .as_ref()
                .map(|l| page_count(l, probe_lpp))
                .unwrap_or(0);
            let total_pages = all_pages.max(sel_pages).max(1);

            let mut dlg = PrintDlgW {
                l_struct_size: std::mem::size_of::<PrintDlgW>() as u32,
                hwnd_owner: std::ptr::null_mut(),
                dev_mode: std::ptr::null_mut(),
                dev_names: std::ptr::null_mut(),
                dc: std::ptr::null_mut(),
                flags: PD_RETURNDC | PD_PAGENUMS | PD_SELECTION,
                from_page: 1,
                to_page: total_pages.min(u16::MAX as usize) as u16,
                min_page: 1,
                max_page: total_pages.min(u16::MAX as usize) as u16,
                copies: 1,
                instance: std::ptr::null_mut(),
                cust_data: 0,
                print_hook: std::ptr::null_mut(),
                setup_hook: std::ptr::null_mut(),
                print_template_name: std::ptr::null(),
                setup_template_name: std::ptr::null(),
                print_template: std::ptr::null_mut(),
                setup_template: std::ptr::null_mut(),
            };
            if PrintDlgW(&mut dlg) == 0 {
                let err = CommDlgExtendedError();
                if err == 0 {
                    return Err("print cancelled".into());
                }
                return Err(format!("print dialog failed ({err})"));
            }
            let dc = dlg.dc;
            let use_selection = dlg.flags & PD_SELECTION != 0 && job.selection_lines.is_some();
            let lines: &[String] = if use_selection {
                job.selection_lines.as_ref().unwrap()
            } else {
                &job.lines
            };
            let use_pages = dlg.flags & PD_PAGENUMS != 0;
            let from = if use_pages && dlg.from_page >= 1 { dlg.from_page as usize } else { 1 };
            let to = if use_pages && dlg.to_page >= (from as u16) {
                dlg.to_page as usize
            } else {
                page_count(lines, probe_lpp)
            };
            let copies = (dlg.copies.max(1)) as usize;
            let collate = dlg.flags & PD_COLLATE != 0;

            let title_w: Vec<u16> = job.title.encode_utf16().chain(std::iter::once(0)).collect();
            let info = DocInfoW {
                cb_size: std::mem::size_of::<DocInfoW>() as i32,
                doc_name: title_w.as_ptr(),
                output: std::ptr::null(),
                datatype: std::ptr::null(),
                type_: 0,
            };
            if StartDocW(dc, &info) <= 0 {
                DeleteDC(dc);
                return Err("StartDoc failed".into());
            }
            let font = make_font(dc, &font_name);
            let old = SelectObject(dc, font);
            let lpp = lines_per_page(dc);
            let do_page = |dc: Hdc, page: usize, lines: &[String], lpp: usize| {
                if StartPage(dc) <= 0 {
                    return;
                }
                let mx = GetDeviceCaps(dc, LOGPIXELSX).max(1);
                let my = GetDeviceCaps(dc, LOGPIXELSY).max(1);
                let x = mx;
                let mut y = my;
                let start = (page - 1) * lpp;
                for line in lines.iter().skip(start).take(lpp) {
                    let w: Vec<u16> = line.encode_utf16().collect();
                    if !w.is_empty() {
                        TextOutW(dc, x, y, w.as_ptr(), w.len() as i32);
                    }
                    y += line_height(dc);
                }
                EndPage(dc);
            };
            let pages: Vec<usize> = (from..=to.max(from)).collect();
            if collate {
                for _copy in 0..copies {
                    for &p in &pages {
                        do_page(dc, p, lines, lpp);
                    }
                }
            } else {
                for &p in &pages {
                    for _copy in 0..copies {
                        do_page(dc, p, lines, lpp);
                    }
                }
            }
            SelectObject(dc, old);
            DeleteObject(font);
            EndDoc(dc);
            DeleteDC(dc);
            Ok(())
        }
    }

    #[allow(non_snake_case)]
    #[link(name = "gdi32")]
    extern "system" {
        #[link_name = "CreateDCW"]
        fn CreateDCW(driver: *const u16, device: *const u16, output: *const u16, devmode: *const c_void) -> Hdc;
    }

    unsafe fn make_font(dc: Hdc, face_name: &[u16]) -> HObj {
        let dpi_y = GetDeviceCaps(dc, LOGPIXELSY).max(72);
        // 10pt, negative height = character height
        let height = -(10 * dpi_y / 72);
        CreateFontW(height, 0, 0, 0, 400, 0, 0, 0, 0, 3, 2, 1, 49, face_name.as_ptr())
    }

    unsafe fn line_height(dc: Hdc) -> i32 {
        let sample: Vec<u16> = "Ag".encode_utf16().collect();
        let mut sz = Size::default();
        if GetTextExtentPoint32W(dc, sample.as_ptr(), sample.len() as i32, &mut sz) != 0 && sz.cy > 0 {
            sz.cy
        } else {
            16
        }
    }

    unsafe fn lines_per_page(dc: Hdc) -> usize {
        let h = GetDeviceCaps(dc, VERTRES).max(1);
        let my = GetDeviceCaps(dc, LOGPIXELSY).max(1);
        let lh = line_height(dc).max(1);
        (((h - 2 * my).max(lh)) / lh) as usize
    }

    fn page_count(lines: &[String], per_page: usize) -> usize {
        if lines.is_empty() || per_page == 0 {
            1
        } else {
            lines.len().div_ceil(per_page)
        }
    }
}

pub fn run_print(job: &PrintJob) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::run(job)
    }
    #[cfg(not(windows))]
    {
        let _ = job;
        Err("Printing is only supported on Windows for now".into())
    }
}
