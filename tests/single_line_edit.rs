use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Window};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    #[edition = "1.19"]
    import { SingleLineEdit } from "ui/single_line_edit.slint";
    export { DialogJumpWindow, JumpResult } from "ui/dialog_jump.slint";
    export { BatchRenameWindow } from "ui/batch_rename.slint";
    export component EditWindow inherits Window {
        width: 160px;
        height: 28px;
        in property <bool> pressed;
        in property <length> edit-width: 160px;
        out property <int> anchor: edit.anchor-byte;
        out property <int> caret: edit.caret-byte;
        public function focus-edit() { edit.focus-input(); }
        edit := SingleLineEdit {
            x: 0px;
            width: root.edit-width;
            height: 100%;
            mouse-pressed: root.pressed;
        }
    }
}

#[derive(Clone, Default)]
struct Headless(Rc<Cell<Duration>>);

impl Headless {
    fn start() -> Self {
        let clock = Self::default();
        platform::set_platform(Box::new(clock.clone())).unwrap();
        clock
    }

    fn advance(&self, ticks: u32) {
        for _ in 0..ticks {
            self.0.set(self.0.get() + Duration::from_millis(20));
            platform::update_timers_and_animations();
        }
    }

    // 在同一行按下后，依次移动到指定 x 并停留若干帧。空路径表示单击。
    fn drag(
        &self,
        window: &Window,
        pressed: impl Fn(bool),
        start: (f32, f32),
        moves: &[(f32, u32)],
    ) {
        let button = PointerEventButton::Left;
        let mut position = LogicalPosition::new(start.0, start.1);
        pressed(true);
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        for &(x, ticks) in moves {
            position.x = x;
            window.dispatch_event(WindowEvent::PointerMoved { position });
            self.advance(ticks);
        }
        pressed(false);
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        platform::update_timers_and_animations();
    }
}

impl platform::Platform for Headless {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn platform::WindowAdapter>, slint::PlatformError> {
        Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
    }

    fn duration_since_start(&self) -> Duration {
        self.0.get()
    }
}

fn type_text(window: &Window, text: &str) {
    window.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    platform::update_timers_and_animations();
}

#[test]
fn drag_left_from_right_margin_selects_from_end() {
    let clock = Headless::start();
    for (text, width) in [
        ("short".to_owned(), 160.),
        ("0123456789".repeat(8), 160.),
        ("文件夹abc".repeat(12), 160.),
        // 向空搜索框粘贴长文本后，清空按钮和间距在下一次布局占掉 20px。
        ("0123456789".repeat(30), 140.),
    ] {
        let ui = EditWindow::new().unwrap();
        ui.show().unwrap();
        ui.invoke_focus_edit();
        let window = ui.window();
        type_text(window, &text);
        ui.set_edit_width(width);
        clock.advance(1);
        let end = text.len() as i32;
        assert_eq!(ui.get_caret(), end);

        // 从视口最右侧的光标留白按下，向左拖动；只获得焦点不会产生选区。
        clock.drag(window, |v| ui.set_pressed(v), (width - 1., 14.), &[(6., 0)]);
        assert_eq!(ui.get_anchor(), end);
        assert!((0..end).contains(&ui.get_caret()));
        assert!(text.is_char_boundary(ui.get_caret() as usize));
        ui.hide().unwrap();
    }
}

#[test]
fn reversing_at_an_endpoint_resumes_scrolling_without_releasing() {
    let clock = Headless::start();
    let ui = EditWindow::new().unwrap();
    ui.show().unwrap();
    ui.invoke_focus_edit();
    let text = "0123456789".repeat(12);
    type_text(ui.window(), &text);
    // 先在左端停到不再滚，再不经中间位置直接移到右端。
    clock.drag(
        ui.window(),
        |v| ui.set_pressed(v),
        (120., 14.),
        &[(-4., 32), (164., 32)],
    );
    assert!((1..text.len() as i32).contains(&ui.get_anchor()));
    assert_eq!(ui.get_caret(), text.len() as i32);
    // 鼠标在边缘松开后应立即停下，不能继续扩选。
    clock.drag(ui.window(), |v| ui.set_pressed(v), (159., 14.), &[(-4., 2)]);
    let caret = ui.get_caret();
    assert!((1..ui.get_anchor()).contains(&caret));
    clock.advance(32);
    assert_eq!(ui.get_caret(), caret);
    ui.hide().unwrap();
}

#[test]
fn jump_search_drag_replaces_only_the_selected_suffix() {
    let clock = Headless::start();
    let text = "0123456789".repeat(8);
    for placement in ["top", "bottom"] {
        let ui = DialogJumpWindow::new().unwrap();
        ui.set_window_width(207.);
        ui.set_placement(placement.into());
        ui.show().unwrap();
        ui.invoke_init_focus();
        type_text(ui.window(), &text);
        ui.set_results(slint::ModelRc::from([JumpResult::default()]));
        platform::update_timers_and_animations();
        // 右侧留白 12px；底部吸附时一行候选在输入框上方。
        let y = if placement == "top" {
            20.
        } else {
            ui.get_content_height() - 20.
        };
        clock.drag(
            ui.window(),
            |v| ui.set_mouse_left_pressed(v),
            (194., y),
            &[(41., 0)],
        );
        type_text(ui.window(), "!");
        let query = ui.get_query();
        let prefix = query.strip_suffix('!').unwrap();
        assert!(
            !prefix.is_empty() && prefix.len() < text.len() && text.starts_with(prefix),
            "{placement}: {query}"
        );
        ui.hide().unwrap();
    }
}

#[test]
fn batch_rename_holding_left_edge_selects_back_to_start() {
    let clock = Headless::start();
    let ui = BatchRenameWindow::new().unwrap();
    ui.set_search_label("Search".into());
    ui.set_replace_label("Replace".into());
    ui.show().unwrap();
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(800., 600.));
    let text = "0123456789".repeat(12);
    // 288px 控制区，布局边距 12px，输入框内边距 8px。
    let pressed = |v| ui.set_mouse_left_pressed(v);
    let check = |y, field: fn(&BatchRenameWindow) -> slint::SharedString| {
        clock.drag(window, pressed, (100., y), &[]);
        type_text(window, &text);
        assert_eq!(field(&ui), text.as_str());
        clock.drag(window, pressed, (267., y), &[(18., 32)]);
        type_text(window, "!");
        assert_eq!(field(&ui), "!", "y={y}");
    };
    check(50., BatchRenameWindow::get_search_text);
    check(241., BatchRenameWindow::get_replace_text);
    ui.hide().unwrap();
}
