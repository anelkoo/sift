use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, List, ListState, Paragraph};
use sift_core::Index;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const LIMIT: usize = 1000;

pub fn run(roots: Vec<PathBuf>) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        let _ = tx.send(Index::build(&roots));
    });

    let mut term = ratatui::init();
    let mut ix: Option<Index> = None;
    let mut status = String::from("Indexing…");
    let mut query = String::new();
    let mut hits: Vec<u32> = Vec::new();
    let mut state = ListState::default();
    let mut dirty = false;

    let result = loop {
        if ix.is_none()
            && let Ok(built) = rx.try_recv()
        {
            status = format!("{} entries indexed in {:.1?}", built.len(), started.elapsed());
            ix = Some(built);
            dirty = true;
        }
        if dirty {
            if let Some(ix) = &ix {
                hits = ix.search(&query, LIMIT);
                state.select(if hits.is_empty() { None } else { Some(0) });
            }
            dirty = false;
        }

        let rows: Vec<Line> = match &ix {
            Some(ix) => hits
                .iter()
                .map(|&id| {
                    let h = ix.hit(id);
                    let size = if h.is_dir { "dir".into() } else { human(h.size) };
                    Line::from(format!("{:>9}  {}", size, h.path.display()))
                })
                .collect(),
            None => Vec::new(),
        };
        let shown = rows.len();

        if let Err(e) = term.draw(|f| {
            let [input, list, foot] = Layout::vertical([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .areas(f.area());
            f.render_widget(Paragraph::new(query.as_str()).block(Block::bordered().title(" Sift ")), input);
            f.set_cursor_position((input.x + 1 + query.chars().count() as u16, input.y + 1));
            let title = format!(" {} results{} ", shown, if shown == LIMIT { "+" } else { "" });
            f.render_stateful_widget(
                List::new(rows)
                    .block(Block::bordered().title(title))
                    .highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
                list,
                &mut state,
            );
            f.render_widget(
                Paragraph::new(format!("{status}  ·  Enter: show in folder  ·  Esc: quit")),
                foot,
            );
        }) {
            break Err(e.into());
        }

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let Event::Key(k) = event::read()? else { continue };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        match k.code {
            KeyCode::Esc => break Ok(()),
            KeyCode::Char(c) => {
                query.push(c);
                dirty = true;
            }
            KeyCode::Backspace => {
                query.pop();
                dirty = true;
            }
            KeyCode::Down => state.select_next(),
            KeyCode::Up => state.select_previous(),
            KeyCode::Enter => {
                if let (Some(ix), Some(i)) = (&ix, state.selected())
                    && let Some(&id) = hits.get(i)
                {
                    reveal(&ix.hit(id).path);
                }
            }
            _ => {}
        }
    };
    ratatui::restore();
    result
}

fn human(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.1} {}", U[u]) }
}

/// Open the file manager with the file selected.
fn reveal(p: &Path) {
    let _ = if cfg!(windows) {
        std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg("-R").arg(p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn()
    };
}
