use std::sync::mpsc::SyncSender;

use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Line},
    term::{
        Config, TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{self, *},
};
use nexo_contracts::terminal::*;

const HISTORY: usize = 500;
const HISTORY_HEADROOM: usize = 256;
const COMBINING: usize = 8;

pub(crate) struct Emulator {
    terminal: Grid,
    parser: Processor,
    osc: Osc,
    clean: Vec<u8>,
}

impl Emulator {
    pub(crate) fn new(size: TerminalSize, reply: SyncSender<Vec<u8>>) -> Self {
        let config = Config {
            scrolling_history: HISTORY + HISTORY_HEADROOM,
            ..Config::default()
        };
        Self {
            terminal: Grid {
                term: Term::new(config, &Size(size), Replies(reply)),
                screen_base: 1,
            },
            parser: Processor::default(),
            osc: Osc::Text,
            clean: Vec::with_capacity(256),
        }
    }

    pub(crate) fn advance(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(256) {
            self.clean.clear();
            self.osc.copy(chunk, &mut self.clean);
            self.parser.advance(&mut self.terminal, &self.clean);
        }
    }

    pub(crate) fn flush_synchronized(&mut self) -> bool {
        if self
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= std::time::Instant::now())
        {
            self.parser.stop_sync(&mut self.terminal);
            return true;
        }
        false
    }

    pub(crate) fn resize(&mut self, size: TerminalSize) {
        self.terminal.new_row_ids();
        self.terminal.term.resize(Size(size));
    }

    pub(crate) fn mode(&self) -> TermMode {
        *self.terminal.term.mode()
    }

    pub(crate) fn snapshot(&self, viewport: TerminalViewport, revision: u64) -> TerminalFrame {
        let grid = self.terminal.term.grid();
        let rows = grid.screen_lines() as u16;
        let columns = grid.columns() as u16;
        let history = grid.history_size() as u64;
        let base = self.terminal.screen_base;
        let oldest = base.saturating_sub(history);
        let (start, end, cursor) = match viewport {
            TerminalViewport::Screen => {
                let point = grid.cursor.point;
                (
                    base,
                    base + u64::from(rows),
                    Some(TerminalCursor {
                        row: point.line.0 as u16,
                        column: point.column.0.min(usize::from(columns) - 1) as u16,
                        visible: self.mode().contains(TermMode::SHOW_CURSOR),
                    }),
                )
            }
            TerminalViewport::History {
                first_row,
                row_count,
            } => {
                let start = first_row.clamp(oldest, base);
                (
                    start,
                    start.saturating_add(u64::from(row_count)).min(base),
                    None,
                )
            }
        };
        TerminalFrame {
            revision,
            size: TerminalSize { rows, columns },
            oldest_history_row: (history != 0).then_some(oldest),
            cursor,
            rows: (start..end)
                .map(|id| {
                    let line = Line((id as i64 - base as i64) as i32);
                    let source = &grid[line];
                    TerminalRow {
                        id,
                        wraps_to_next: source[Column(usize::from(columns) - 1)]
                            .flags
                            .contains(Flags::WRAPLINE),
                        cells: (0..usize::from(columns))
                            .map(|index| cell(&source[Column(index)]))
                            .collect(),
                    }
                })
                .collect(),
        }
    }
}

struct Size(TerminalSize);
impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows.into()
    }
    fn columns(&self) -> usize {
        self.0.columns.into()
    }
}

struct Replies(SyncSender<Vec<u8>>);
impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            let _ = self.0.try_send(text.into_bytes());
        }
    }
}

struct Grid {
    term: Term<Replies>,
    screen_base: u64,
}

impl Grid {
    fn new_row_ids(&mut self) {
        self.screen_base += (HISTORY + HISTORY_HEADROOM + 256) as u64;
    }

    fn history_after(&mut self, before: usize) {
        let count = self.term.grid().history_size();
        self.screen_base += count.saturating_sub(before) as u64;
        if count > HISTORY {
            self.term.grid_mut().update_history(HISTORY);
            self.term
                .grid_mut()
                .update_history(HISTORY + HISTORY_HEADROOM);
        }
    }
}

macro_rules! forward {
    ($($name:ident($($arg:ident : $ty:ty),*);)*) => {$(
        fn $name(&mut self, $($arg: $ty),*) {
            self.term.$name($($arg),*);
        }
    )*};
}

impl Handler for Grid {
    fn input(&mut self, character: char) {
        let grid = self.term.grid();
        let point = grid.cursor.point;
        let mut column = point.column.0;
        if !grid.cursor.input_needs_wrap {
            column = column.saturating_sub(1);
        }
        if grid[point.line][Column(column)]
            .flags
            .contains(Flags::WIDE_CHAR_SPACER)
        {
            column = column.saturating_sub(1);
        }
        if grid[point.line][Column(column)]
            .zerowidth()
            .is_some_and(|marks| marks.len() >= COMBINING)
            && unicode_width::UnicodeWidthChar::width(character) == Some(0)
        {
            return;
        }
        let before = grid.history_size();
        self.term.input(character);
        self.history_after(before);
    }

    fn linefeed(&mut self) {
        let before = self.term.grid().history_size();
        self.term.linefeed();
        self.history_after(before);
    }
    fn newline(&mut self) {
        let before = self.term.grid().history_size();
        self.term.newline();
        self.history_after(before);
    }
    fn scroll_up(&mut self, rows: usize) {
        let before = self.term.grid().history_size();
        self.term.scroll_up(rows);
        self.history_after(before);
    }
    fn clear_screen(&mut self, mode: ClearMode) {
        let before = self.term.grid().history_size();
        self.term.clear_screen(mode);
        self.history_after(before);
    }
    fn reset_state(&mut self) {
        self.new_row_ids();
        self.term.reset_state();
    }
    fn set_private_mode(&mut self, mode: PrivateMode) {
        let alternative = self.term.mode().contains(TermMode::ALT_SCREEN);
        self.term.set_private_mode(mode);
        if alternative != self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.new_row_ids();
        }
    }
    fn unset_private_mode(&mut self, mode: PrivateMode) {
        let alternative = self.term.mode().contains(TermMode::ALT_SCREEN);
        self.term.unset_private_mode(mode);
        if alternative != self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.new_row_ids();
        }
    }

    forward! {
        set_cursor_style(style: Option<CursorStyle>); set_cursor_shape(shape: CursorShape);
        goto(line: i32, column: usize); goto_line(line: i32); goto_col(column: usize);
        insert_blank(count: usize); move_up(count: usize); move_down(count: usize);
        identify_terminal(intermediate: Option<char>); device_status(report: usize);
        move_forward(count: usize); move_backward(count: usize);
        move_down_and_cr(count: usize); move_up_and_cr(count: usize);
        put_tab(count: u16); backspace(); carriage_return(); substitute();
        set_horizontal_tabstop(); scroll_down(count: usize);
        insert_blank_lines(count: usize); delete_lines(count: usize);
        erase_chars(count: usize); delete_chars(count: usize);
        move_backward_tabs(count: u16); move_forward_tabs(count: u16);
        save_cursor_position(); restore_cursor_position(); clear_line(mode: LineClearMode);
        clear_tabs(mode: TabulationClearMode); set_tabs(interval: u16); reverse_index();
        terminal_attribute(attr: Attr); set_mode(mode: Mode); unset_mode(mode: Mode);
        report_mode(mode: Mode); report_private_mode(mode: PrivateMode);
        set_scrolling_region(top: usize, bottom: Option<usize>);
        set_keypad_application_mode(); unset_keypad_application_mode();
        set_active_charset(index: CharsetIndex); configure_charset(index: CharsetIndex, charset: StandardCharset);
        decaln(); text_area_size_pixels(); text_area_size_chars();
    }
}

// OSC is outside the UI contract. Discard it before VTE accumulates payloads,
// including titles, hyperlink URLs and clipboard requests.
enum Osc {
    Text,
    Escape,
    Payload,
    End,
}
impl Osc {
    fn copy(&mut self, input: &[u8], output: &mut Vec<u8>) {
        for &byte in input {
            *self = match (&self, byte) {
                (Self::Text | Self::Payload, 0x1b) => {
                    if matches!(self, Self::Text) {
                        Self::Escape
                    } else {
                        Self::End
                    }
                }
                (Self::Text, _) => {
                    output.push(byte);
                    Self::Text
                }
                (Self::Escape | Self::End, b']') => Self::Payload,
                (Self::End, b'\\') | (Self::Payload, 7 | 0x18 | 0x1a) => Self::Text,
                (Self::Payload, _) => Self::Payload,
                (Self::Escape | Self::End, 0x1b) => Self::Escape,
                (Self::Escape | Self::End, _) => {
                    output.extend_from_slice(&[0x1b, byte]);
                    Self::Text
                }
            };
        }
    }
}

fn cell(cell: &Cell) -> TerminalCell {
    let flags = cell.flags;
    let width = if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
        0
    } else if flags.contains(Flags::WIDE_CHAR) {
        2
    } else {
        1
    };
    let mut text = String::new();
    if width != 0 {
        text.push(cell.c);
        text.extend(cell.zerowidth().unwrap_or_default());
    }
    TerminalCell {
        text,
        width,
        foreground: color(cell.fg),
        background: color(cell.bg),
        attributes: TerminalAttributes {
            bold: flags.contains(Flags::BOLD),
            dim: flags.contains(Flags::DIM),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            inverse: flags.contains(Flags::INVERSE),
            hidden: flags.contains(Flags::HIDDEN),
            strikeout: flags.contains(Flags::STRIKEOUT),
        },
    }
}
fn color(color: ansi::Color) -> TerminalColor {
    match color {
        ansi::Color::Spec(rgb) => TerminalColor::Rgb(rgb.r, rgb.g, rgb.b),
        ansi::Color::Indexed(index) => TerminalColor::Indexed(index),
        ansi::Color::Named(name) if (name as u16) < 16 => TerminalColor::Indexed(name as u8),
        ansi::Color::Named(_) => TerminalColor::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn emulator() -> Emulator {
        let (tx, _) = mpsc::sync_channel(1);
        Emulator::new(
            TerminalSize {
                rows: 6,
                columns: 12,
            },
            tx,
        )
    }

    #[test]
    fn history_is_bounded_with_increasing_row_ids() {
        let mut emulator = emulator();
        for _ in 0..700 {
            emulator.advance(b"nexo\r\n");
        }
        let screen = emulator.snapshot(TerminalViewport::Screen, 1);
        let oldest = screen.oldest_history_row.unwrap();
        assert_eq!(screen.rows[0].id - oldest, HISTORY as u64);
        let history = emulator.snapshot(
            TerminalViewport::History {
                first_row: 0,
                row_count: 20,
            },
            1,
        );
        assert_eq!(history.rows.len(), 20);
        assert_eq!(history.rows[0].id, oldest);
        assert!(
            history
                .rows
                .windows(2)
                .all(|pair| pair[0].id + 1 == pair[1].id)
        );
    }

    #[test]
    fn ignores_split_osc_and_limits_combining_marks() {
        let mut emulator = emulator();
        emulator.advance(b"\x1b");
        emulator.advance(b"]8;;");
        for _ in 0..10_000 {
            emulator.advance(b"payload");
        }
        emulator.advance(b"\x1b\\x");
        for _ in 0..100 {
            emulator.advance("\u{301}".as_bytes());
        }
        emulator.advance("漢".as_bytes());
        let cells = &emulator.snapshot(TerminalViewport::Screen, 1).rows[0].cells;
        assert_eq!(cells[0].text.chars().count(), 1 + COMBINING);
        assert_eq!(cells[0].text.chars().next(), Some('x'));
        assert_eq!(cells[1].width, 2);
        assert_eq!(cells[2].width, 0);
    }

    #[test]
    fn alternative_screen_does_not_pollute_main_history() {
        let mut emulator = emulator();
        for _ in 0..10 {
            emulator.advance(b"main\r\n");
        }
        let before = emulator.snapshot(TerminalViewport::Screen, 1);
        emulator.advance(b"\x1b[?1049h");
        for _ in 0..50 {
            emulator.advance(b"alternate\r\n");
        }
        assert_eq!(
            emulator
                .snapshot(TerminalViewport::Screen, 2)
                .oldest_history_row,
            None
        );
        emulator.advance(b"\x1b[?1049l");
        let restored = emulator.snapshot(TerminalViewport::Screen, 3);
        assert_eq!(before.rows[0].cells, restored.rows[0].cells);
        assert!(restored.oldest_history_row.is_some());
    }
}
