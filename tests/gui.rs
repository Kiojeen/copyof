//! The real window with a real search, drawn nowhere: keys go in, and what would be on the screen comes out.
#![cfg(feature = "gui")]
use copyof::gui::{Gui, Phase};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Clipboard, Key, Platform, PlatformError, WindowAdapter, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, Model, PhysicalSize, Rgb8Pixel, SharedString};
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Nowhere(Rc<MinimalSoftwareWindow>, Instant, Rc<RefCell<String>>);
impl Platform for Nowhere {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.1.elapsed()
    }
    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            *self.2.borrow_mut() = text.into();
        }
    }
}

/// One test, because the platform can be set only once.
#[test]
fn a_search_from_start_to_end() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clipboard = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(Nowhere(screen.clone(), Instant::now(), clipboard.clone()))).unwrap();
    let gui = Gui::new().unwrap();
    let w = &gui.window;
    screen.set_size(PhysicalSize::new(1080, 700));
    w.show().unwrap();
    let draw = || {
        update_timers_and_animations();
        let mut pixels = vec![Rgb8Pixel::default(); 1080 * 700];
        screen.request_redraw();
        screen.draw_if_needed(|r| {
            r.render(&mut pixels, 1080);
        });
    };
    let wait = || {
        let from = Instant::now();
        while matches!(w.get_phase(), Phase::Working | Phase::Stopping) {
            assert!(from.elapsed() < Duration::from_secs(30));
            draw();
            std::thread::sleep(Duration::from_millis(10));
        }
        draw();
    };
    let press = |key: SharedString| {
        screen.dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
        screen.dispatch_event(WindowEvent::KeyReleased { text: key });
        draw();
    };
    let click = |x: f32, y: f32| {
        let position = slint::LogicalPosition::new(x, y);
        screen.dispatch_event(WindowEvent::PointerPressed { position, button: slint::platform::PointerEventButton::Left });
        screen.dispatch_event(WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
        draw();
    };

    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [("a/تقرير المبيعات.pdf", "one"), ("b/تقرير المبيعات.pdf", "one"), ("a/big", "a longer text"), ("b/big", "a longer text"), ("b/big too", "a longer text"), ("alone", "something else")] {
        fs::create_dir_all(dir.path().join(name).parent().unwrap()).unwrap();
        fs::write(dir.path().join(name), text).unwrap();
    }
    fs::create_dir(dir.path().join("node_modules")).unwrap();
    w.set_entire_system(false);
    gui.add_place(dir.path());
    gui.add_place(dir.path());
    assert_eq!(w.get_places().row_count(), 1, "the same place is not listed twice");
    draw();
    w.invoke_begin();
    assert_eq!(w.get_phase(), Phase::Working);
    wait();
    assert_eq!((w.get_phase(), w.get_set_count(), w.get_skipped_count()), (Phase::Done, 2, 1));
    let sets = || w.get_sets().iter().map(|l| format!("{} {} {}", l.name.trim_start_matches('\u{200e}'), l.copies, l.wasted)).collect::<Vec<_>>();
    assert_eq!(sets(), ["big 3 copies 26 B", "تقرير المبيعات.pdf 2 copies 3 B"]);
    // The set that wastes the most is open on the right, and the keyboard is on the left list.
    let folders = || w.get_copies().iter().map(|l| format!("{} {}", l.differs, l.name)).collect::<Vec<_>>();
    assert_eq!((w.get_current_set(), w.get_set_name().as_str(), folders()), (0, "big", vec!["a big".into(), "b big".into(), "b big too".into()]));
    press(Key::DownArrow.into());
    assert_eq!((w.get_current_set(), folders()), (1, vec!["a ".to_string(), "b ".into()]));
    // Right goes to the copies, where Ctrl+C takes the path. Left goes back.
    press(Key::RightArrow.into());
    press(Key::DownArrow.into());
    assert_eq!((w.get_current_set(), w.get_current_copy()), (1, 1));
    screen.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    press("c".into());
    screen.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
    assert_eq!(*clipboard.borrow(), copyof::text::exact(&fs::canonicalize(dir.path().join("b/تقرير المبيعات.pdf")).unwrap()));
    press(Key::LeftArrow.into());
    press(Key::Home.into());
    assert_eq!((w.get_current_set(), w.get_set_name().as_str()), (0, "big"));
    // A click on the second set.
    click(200.0, 200.0);
    assert_eq!(w.get_current_set(), 1);

    for (text, left, name) in [("المبيعات", 1, "تقرير المبيعات.pdf"), ("nowhere", 0, ""), ("", 2, "big")] {
        w.invoke_filter_changed(text.into());
        draw();
        assert_eq!((w.get_sets().row_count(), w.get_set_name().trim_start_matches('\u{200e}')), (left, name));
    }
    w.set_show_skipped(true);
    w.set_current_skipped(0);
    draw();
    assert_eq!((w.get_skipped().row_count(), w.get_skipped_path().as_str()), (1, ""));
    press(Key::RightArrow.into());
    press(Key::DownArrow.into());
    assert!(w.get_skipped().row_count() == 2 && w.get_skipped_path().ends_with("node_modules"));
    // Left closes the reason and goes to it.
    press(Key::LeftArrow.into());
    assert_eq!((w.get_skipped().row_count(), w.get_current_skipped()), (1, 0));

    w.invoke_back();
    draw();
    assert_eq!((w.get_phase(), w.get_places().row_count(), w.get_entire_system(), w.get_sets().row_count()), (Phase::Ready, 1, false, 0));

    // Cancelled, then something that cannot start.
    w.invoke_begin();
    w.invoke_stop();
    assert_eq!(w.get_phase(), Phase::Stopping);
    wait();
    assert_eq!((w.get_phase(), w.get_sets().row_count()), (Phase::Stopped, 0));
    gui.add_place(Path::new("not a folder"));
    w.invoke_begin();
    wait();
    assert!(w.get_phase() == Phase::Failed && w.get_trouble().contains("not a folder"));
}
