// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

//!
//! Interactive picker of `silence pull`: the project's templates, the common ones (see `Template::common`)
//! and a custom repository given by its URL.
//!

use crate::*;

use backend::templates::*;

use std::sync::Mutex;

use iocraft::prelude::*;

/// Fields of the custom repository's row.
const CUSTOM_FIELDS: &[&str] = &["URL", "Paths", "Version"];

/// Shows the picker and returns the templates to pull (none if cancelled).
/// NOTE: `configured` templates are selected by default.
pub async fn pick_templates(configured: CheapVec<Template>) -> Result<CheapVec<Template>> {
    let mut entries = configured
        .iter()
        .cloned()
        .map(|template| (template, true))
        .collect::<CheapVec<_>>();

    // Common templates that aren't configured yet.
    for template in Template::common() {
        if !configured.iter().any(|_template| {
            _template.repo() == template.repo() || _template.name() == template.name()
        }) {
            entries.push((template, false));
        }
    }

    let output = Arc::new(Mutex::new(None));

    element! {
        PullPicker(entries: entries, output: output.to_owned())
    }
    .render_loop()
    .await?;

    let picked = output.lock().unwrap().take();

    Ok(picked.unwrap_or_default())
}

#[derive(Default, Props)]
struct PullPickerProps {
    /// Templates and whether they are selected.
    entries: CheapVec<(Template, bool)>,
    /// The picked templates, set on submit.
    output: Arc<Mutex<Option<CheapVec<Template>>>>,
}

#[component]
fn PullPicker(mut hooks: Hooks, props: &PullPickerProps) -> impl Into<AnyElement<'static>> {
    let mut system = hooks.use_context_mut::<SystemContext>();

    let mut entries = hooks.use_state(|| props.entries.to_owned());
    let mut cursor = hooks.use_state(|| 0usize);
    let mut field = hooks.use_state(|| 0usize);
    let mut custom = hooks.use_state(|| ["".to_string(), "web".to_string(), "latest".to_string()]);
    let mut error = hooks.use_state(|| None::<String>);
    let mut done = hooks.use_state(|| false);

    // The last row is the custom repository.
    let custom_row = entries.read().len();

    hooks.use_terminal_events({
        let output = props.output.to_owned();

        move |event| match event {
            TerminalEvent::Key(KeyEvent { code, kind, .. }) if kind != KeyEventKind::Release => {
                match code {
                    KeyCode::Up => cursor.set(cursor.get().saturating_sub(1)),
                    KeyCode::Down => cursor.set((cursor.get() + 1).min(custom_row)),
                    KeyCode::Tab if cursor.get() == custom_row => {
                        field.set((field.get() + 1) % CUSTOM_FIELDS.len())
                    }
                    KeyCode::Char(' ') if cursor.get() < custom_row => {
                        let ix = cursor.get();
                        let selected = &mut entries.write()[ix].1;
                        *selected = !*selected;
                    }
                    // The custom repository's fields are edited in place.
                    KeyCode::Char(char) if cursor.get() == custom_row => {
                        custom.write()[field.get()].push(char)
                    }
                    KeyCode::Backspace if cursor.get() == custom_row => {
                        custom.write()[field.get()].pop();
                    }
                    KeyCode::Enter => {
                        let mut picked = entries
                            .read()
                            .iter()
                            .filter(|(_, selected)| *selected)
                            .map(|(template, _)| template.to_owned())
                            .collect::<CheapVec<_>>();

                        let [url, paths, version] = custom.read().to_owned();

                        if !url.trim().is_empty() {
                            match Template::from_url(
                                &url,
                                paths
                                    .split([',', ' '])
                                    .filter(|path| !path.is_empty())
                                    .map(CompactString::from)
                                    .collect(),
                                Some(version.trim())
                                    .filter(|version| !version.is_empty())
                                    .map(CompactString::from),
                            ) {
                                Ok(template) => picked.push(template),
                                Err(err) => return error.set(Some(err.to_string())),
                            }
                        }

                        *output.lock().unwrap() = Some(picked);
                        done.set(true);
                    }
                    KeyCode::Esc => done.set(true),
                    _ => (),
                }
            }
            _ => (),
        }
    });

    if done.get() {
        system.exit();
    }

    element! {
        View(
            flex_direction: FlexDirection::Column,
            border_style: BorderStyle::Round,
            border_color: Color::DarkBlue,
            padding_left: 1,
            padding_right: 1,
        ) {
            MixedText(contents: vec![
                MixedTextContent::new("Pull templates  ").weight(Weight::Bold),
                MixedTextContent::new("↑/↓ move · space select · tab next field · enter pull · esc cancel").color(Color::Grey),
            ])
            #(entries.read().iter().enumerate().map(|(ix, (template, selected))| element! {
                View(background_color: (cursor.get() == ix).then_some(Color::Rgb { r: 30, g: 30, b: 40 })) {
                    View(width: 4) {
                        Text(content: if *selected { "[x]" } else { "[ ]" }, color: if *selected { Color::Green } else { Color::Grey })
                    }
                    View(width: 28) {
                        Text(content: template.name().to_string(), weight: Weight::Bold)
                    }
                    View(width: 40) {
                        Text(content: template.repo().to_string())
                    }
                    Text(content: format!("{} ({})", template.paths().join(", "), template.version()), color: Color::Grey)
                }
            }))
            View(
                flex_direction: FlexDirection::Column,
                background_color: (cursor.get() == custom_row).then_some(Color::Rgb { r: 30, g: 30, b: 40 }),
            ) {
                Text(content: "Custom repository", weight: Weight::Bold)
                #(CUSTOM_FIELDS.iter().enumerate().map(|(ix, label)| element! {
                    View(padding_left: 4) {
                        View(width: 10) {
                            Text(content: format!("{}:", label), color: Color::Grey)
                        }
                        View(width: 50, background_color: Color::Rgb { r: 20, g: 20, b: 20 }) {
                            Text(content: match cursor.get() == custom_row && field.get() == ix {
                                true => format!("{}▏", custom.read()[ix]),
                                false => custom.read()[ix].to_owned(),
                            })
                        }
                    }
                }))
            }
            #(error.read().as_ref().map(|error| element! {
                Text(content: error.to_owned(), color: Color::Red)
            }))
        }
    }
}
