use std::{
    io::{Read, Write},
    num::NonZeroU16,
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui::{
    App, AppContext, Bounds, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, Keystroke, ParentElement, QuitMode, Render, StatefulInteractiveElement, Styled,
    TaskExt, Window, WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

mod theme;
use theme::Theme;

const ROWS: u16 = 24;
const COLS: u16 = 80;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct StyledRun {
    text: String,
    style: CellStyle,
}

struct TerminalView {
    focus_handle: FocusHandle,
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Box<dyn Write + Send>,
    _master: Box<dyn MasterPty>,
    _child: Box<dyn Child + Send + Sync>,
    theme: Theme,
    rows: Vec<Vec<StyledRun>>,
}

impl TerminalView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: ROWS,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("failed to open pty");

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        let mut command = CommandBuilder::new(shell);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");

        let child = pair
            .slave
            .spawn_command(command)
            .expect("failed to spawn shell");
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("failed to clone reader");
        let writer = pair.master.take_writer().expect("failed to take writer");
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            NonZeroU16::new(ROWS).unwrap(),
            NonZeroU16::new(COLS).unwrap(),
            0,
        )));

        let reader_parser = parser.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut parser) = reader_parser.lock() {
                            parser.process(&buffer[..n]);
                        }
                    }
                }
            }
        });

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    if this.refresh() {
                        cx.notify();
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();

        Self {
            focus_handle,
            parser,
            writer,
            _master: pair.master,
            _child: child,
            theme: Theme::gruvbox_dark_medium(),
            rows: vec![Vec::new(); ROWS as usize],
        }
    }

    fn refresh(&mut self) -> bool {
        let rows = {
            let parser = self.parser.lock().unwrap();
            let screen = parser.screen();
            let cursor = if screen.hide_cursor() {
                None
            } else {
                Some(screen.cursor_position())
            };

            (0..ROWS)
                .map(|row| {
                    let mut runs: Vec<StyledRun> = Vec::new();
                    for col in 0..COLS {
                        let Some(cell) = screen.cell(row, col) else {
                            continue;
                        };
                        if cell.is_wide_continuation() {
                            continue;
                        }

                        let text = if cell.has_contents() {
                            cell.contents().to_string()
                        } else {
                            " ".to_string()
                        };

                        let mut fg = self.theme.color(cell.fgcolor(), self.theme.foreground);
                        let mut bg = self.theme.color(cell.bgcolor(), self.theme.background);
                        if cell.inverse() {
                            std::mem::swap(&mut fg, &mut bg);
                        }
                        if cursor == Some((row, col)) {
                            fg = self.theme.cursor_text;
                            bg = self.theme.cursor;
                        }

                        let style = CellStyle {
                            fg,
                            bg,
                            bold: cell.bold(),
                            italic: cell.italic(),
                            underline: cell.underline(),
                        };

                        if let Some(last) = runs.last_mut() {
                            if last.style == style {
                                last.text.push_str(&text);
                                continue;
                            }
                        }
                        runs.push(StyledRun { text, style });
                    }
                    runs
                })
                .collect::<Vec<_>>()
        };

        if rows != self.rows {
            self.rows = rows;
            true
        } else {
            false
        }
    }

    fn send_key(&mut self, event: &KeyDownEvent) {
        let bytes = key_to_bytes(&event.keystroke);
        if bytes.is_empty() {
            return;
        }
        let _ = self.writer.write_all(&bytes);
        let _ = self.writer.flush();
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut terminal = div()
            .id("terminal")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(self.theme.background))
            .text_color(rgb(self.theme.foreground))
            .font_family(self.theme.font_family)
            .text_size(px(self.theme.font_size))
            .line_height(px(self.theme.line_height))
            .whitespace_nowrap()
            .p_2()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                this.send_key(event);
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus_handle, cx);
            }));

        for runs in &self.rows {
            let mut row_element = div()
                .h(px(self.theme.line_height))
                .flex()
                .whitespace_nowrap();
            for run in runs {
                let mut span = div()
                    .bg(rgb(run.style.bg))
                    .text_color(rgb(run.style.fg))
                    .child(run.text.clone());
                if run.style.bold {
                    span = span.font_weight(FontWeight::BOLD);
                }
                if run.style.italic {
                    span = span.italic();
                }
                if run.style.underline {
                    span = span.underline();
                }
                row_element = row_element.child(span);
            }
            terminal = terminal.child(row_element);
        }

        terminal
    }
}

fn key_to_bytes(keystroke: &Keystroke) -> Vec<u8> {
    if keystroke.modifiers.platform {
        return Vec::new();
    }

    if keystroke.modifiers.control {
        if let Some(c) = keystroke.key.chars().next() {
            if c.is_ascii_alphabetic() {
                return vec![(c as u8).to_ascii_lowercase() & 0x1f];
            }
        }
    }

    match keystroke.key.as_str() {
        "enter" => b"\r".to_vec(),
        "tab" => b"\t".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "up" => b"\x1b[A".to_vec(),
        "down" => b"\x1b[B".to_vec(),
        "right" => b"\x1b[C".to_vec(),
        "left" => b"\x1b[D".to_vec(),
        "home" => b"\x1b[H".to_vec(),
        "end" => b"\x1b[F".to_vec(),
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        _ => {
            if let Some(text) = &keystroke.key_char {
                if !text.is_empty() {
                    return text.as_bytes().to_vec();
                }
            }
            if keystroke.key.len() == 1 {
                return keystroke.key.as_bytes().to_vec();
            }
            Vec::new()
        }
    }
}

fn main() {
    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(800.0), px(500.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| TerminalView::new(window, cx)),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
