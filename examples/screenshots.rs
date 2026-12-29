//! Draws the window into PNG files with made-up data, without opening it: cargo run --example screenshots -- FOLDER
//! With --readme after the folder only the pictures for README.md: cargo run --example screenshots -- docs/pictures --readme
use copyof::files::{Copy, Found, Set, Skipped, Why};
use copyof::gui::{Gui, Phase};
use copyof::same::{Stage, Watch};
use slint::language::ColorScheme;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter, WindowEvent, update_timers_and_animations};
use slint::{PhysicalSize, Rgb8Pixel};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const SCALE: f32 = 1.5;

struct Paper {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}
impl Platform for Paper {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

fn save(window: &MinimalSoftwareWindow, to: &Path) {
    // Colours fade when they change. Wait for the end of that.
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(40));
        update_timers_and_animations();
    }
    let size = window.size();
    let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
    window.request_redraw();
    window.draw_if_needed(|r| {
        r.render(&mut pixels, size.width as usize);
    });
    let mut png = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(to).unwrap()), size.width, size.height);
    png.set_color(png::ColorType::Rgb);
    png.set_compression(png::Compression::High);
    png.write_header().unwrap().write_image_data(&pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect::<Vec<_>>()).unwrap();
    println!("{}", to.display());
}

fn made_up() -> Found {
    let root = if cfg!(windows) { "D:\\" } else { "/home/me/" };
    let path = |p: &str| format!("{root}{}", p.replace('/', std::path::MAIN_SEPARATOR_STR)).into();
    let set = |size: u64, files: &[&str]| Set {
        size,
        files: files.iter().enumerate().map(|(i, p)| Copy { path: path(p), modified: (1_716_000_000 + i as i64 * 7_654_321) * 1_000_000_000, hard_links: vec![] }).collect(),
    };
    let mut sets = vec![
        set(4_812_300_000, &["Videos/Wedding/ceremony full.mp4", "Backup 2023/Videos/ceremony full.mp4"]),
        set(734_003_200, &["Downloads/ubuntu-24.04-desktop.iso", "Downloads/ubuntu-24.04-desktop (1).iso", "Old laptop/iso/ubuntu.iso"]),
        set(148_900_000, &["العمل/التقارير/تقرير المبيعات 2024 (1).pdf", "العمل/التقارير/تقرير المبيعات 2024.pdf", "Backup 2023/العمل/تقرير المبيعات 2024.pdf"]),
        set(9_400_000, &["الصور/لا إله.jpg", "Phone/DCIM/IMG_2041.jpg"]),
        set(6_200_000, &["Photos/2022/Trip/DSC_0192.jpg", "Photos/Best of 2022/DSC_0192.jpg", "Phone/DCIM/DSC_0192.jpg", "Backup 2023/Photos/DSC_0192.jpg"]),
        set(2_100_000, &["Music/Fairuz/نسم علينا الهوى.mp3", "Phone/Music/نسم علينا الهوى.mp3"]),
        set(1_400_000, &["Documents/Clients/Northern region/2024/Signed contracts and attachments/Contract final (signed).docx", "Documents/Clients/Northern region/2024/Waiting for signature/Contract final.docx", "Backup 2023/Documents/Clients/Northern region/2024/Waiting for signature/Contract final.docx"]),
    ];
    sets[0].files[1].hard_links = vec![path("Backup 2023/All videos/ceremony full.mp4")];
    sets.extend((0..240).map(|n| set(900_000 - n * 3000, &[&format!("Photos/2021/IMG_{:04}.jpg", 1200 + n), &format!("Phone/DCIM/IMG_{:04}.jpg", 1200 + n)])));
    sets.sort_by_key(|s| std::cmp::Reverse(s.wasted()));
    let skip = |p: &str, reason, detail: Option<&str>| Skipped { path: path(p), reason, detail: detail.map(Into::into) };
    let mut skipped = vec![
        skip("Mail/archive.pst", Why::Unreadable, Some("The process cannot access the file because it is being used by another process")),
        skip("Users/guest", Why::Unreadable, Some("Access is denied")),
        skip("العمل/مغلق", Why::Unreadable, Some("Access is denied")),
        skip("$Recycle.Bin", Why::Trash, None),
        skip("System Volume Information", Why::System, None),
        skip("Windows", Why::System, None),
    ];
    skipped.extend((0..38).map(|n| skip(&format!("OneDrive/Archive/scan {n}.pdf"), Why::Cloud, None)));
    skipped.extend((0..12).map(|n| skip(&format!("Code/app {n}/node_modules"), Why::Build, None)));
    Found { sets, skipped, files: 184_233, folders: 22_140, empty: 1_022, small: 0 }
}

fn main() {
    let folder = std::env::args_os().nth(1).expect("name a folder for the pictures");
    let to = |name: &str| Path::new(&folder).join(format!("{name}.png"));
    let paper = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Paper { window: paper.clone(), start: Instant::now() })).unwrap();
    let gui = Gui::new().unwrap();
    let w = &gui.window;
    paper.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: SCALE });
    let resize = |x: f32, y: f32| paper.set_size(PhysicalSize::new((x * SCALE) as u32, (y * SCALE) as u32));
    resize(1080.0, 700.0);
    paper.dispatch_event(WindowEvent::WindowActiveChanged(true));
    slint::ComponentHandle::show(w).unwrap();
    let places: &[&str] = if cfg!(windows) { &["D:\\Photos", "D:\\العمل\\التقارير", "E:\\"] } else { &["/home/me/Photos", "/home/me/العمل/التقارير"] };
    let results = |set: i32| {
        gui.show(made_up());
        w.set_current_set(set);
        w.invoke_set_moved();
    };
    if std::env::args().nth(2).is_some_and(|a| a == "--readme") {
        resize(940.0, 600.0);
        for (scheme, name) in [(ColorScheme::Light, "light"), (ColorScheme::Dark, "dark")] {
            w.invoke_use_colors(scheme);
            results(2);
            save(&paper, &to(&format!("results-{name}")));
        }
        w.invoke_use_colors(ColorScheme::Light);
        places.iter().for_each(|p| gui.add_place(Path::new(p)));
        w.set_entire_system(false);
        w.set_smallest(2);
        w.invoke_back();
        save(&paper, &to("places"));
        return;
    }
    let watch = Watch::default();
    watch.listed.store(214_390, Relaxed);
    watch.enter(Stage::Contents, 68_200_000_000);
    watch.done.store(23_900_000_000, Relaxed);
    watch.read.store(24_300_000_000, Relaxed);
    let skipped = |rows: &[i32], current: i32| {
        w.set_show_skipped(true);
        rows.iter().for_each(|r| w.invoke_skipped_fold(*r, true));
        w.set_current_skipped(current);
        w.invoke_skipped_moved();
    };

    for (scheme, name) in [(ColorScheme::Light, "light"), (ColorScheme::Dark, "dark")] {
        w.invoke_use_colors(scheme);
        w.invoke_back();
        save(&paper, &to(&format!("1-before-{name}")));
        gui.show_progress(&watch);
        save(&paper, &to(&format!("2-during-{name}")));
        results(2);
        save(&paper, &to(&format!("3-results-{name}")));
        skipped(&[0], 1);
        save(&paper, &to(&format!("4-not-compared-{name}")));
    }
    w.invoke_use_colors(ColorScheme::Light);
    results(0);
    save(&paper, &to("5-hard-link"));
    results(4);
    save(&paper, &to("6-different-names"));
    gui.show(Found { files: 912, folders: 40, ..Default::default() });
    save(&paper, &to("7-nothing-found"));
    places.iter().for_each(|p| gui.add_place(Path::new(p)));
    w.set_entire_system(false);
    w.set_with_system(true);
    w.set_phase(Phase::Stopped);
    save(&paper, &to("8-cancelled"));
    w.set_trouble("cannot open E:\\: The device is not ready.".into());
    w.set_phase(Phase::Failed);
    paper.dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Tab.into() });
    save(&paper, &to("9-error-and-focus"));
    resize(820.0, 600.0);
    let long = made_up().sets.iter().position(|s| s.files.iter().any(|f| f.path.ends_with("Contract final.docx"))).unwrap();
    results(long as i32);
    save(&paper, &to("10-smallest-window"));
}
