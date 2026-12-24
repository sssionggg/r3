#![forbid(unsafe_code)]

mod card;

use rune::{ClipboardContent, Color, Cursor, El, FileDialogOptions, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit};

use crate::app::{AppState, RecapReport, RecapUsage, ShareImage, SharePreview, open_external_url};
use crate::ui::theme::{
    Button, ICON_ARROW_LEFT, ICON_ARROW_UP_RIGHT, ICON_COPY, ICON_SHARE, centered_status,
    loading_spinner, small_button,
};

/// The preview keeps the image's 16:9 shape at the dialog's inner width.
const PREVIEW: (f32, f32) = (764.0, 429.75);
/// The preview and its buttons. The dialog holds this height while the image renders.
const BODY_H: f32 = PREVIEW.1 + 58.0;

fn prepare(s: &mut AppState) {
    let Some(report) = &s.recaps.report else {
        return;
    };
    let data = card::Week::new(s, report);
    // Dropping the report (including on environment switches) drops the pending reply.
    let job = rune::task::spawn_reply("weekly recap PNG", s.window_waker.clone(), move || {
        data.render()
    });
    if let Some(report) = &mut s.recaps.report {
        report.share = Some(match job {
            Ok(job) => SharePreview::Rendering(job),
            Err(_) => SharePreview::Failed,
        });
    }
}

pub(super) fn button(report: &RecapReport, k: &Kit) -> El {
    let disabled = matches!(report.usage, RecapUsage::Loading(_));
    let orange = Color::srgb(0xff6234);
    let ink = Color::srgb(0x1d1c1c);
    let mut btn = row()
        .key("weekly-share-open")
        .h(30.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .fill(if disabled { orange.alpha(0.35) } else { orange })
        .role("button")
        .label("Share weekly ticket")
        .child(icon(&ICON_SHARE, 13.5).color(if disabled { ink.alpha(0.55) } else { ink }))
        .child(
            text("Share ticket")
                .font(k.ty.small_medium)
                .color(if disabled { ink.alpha(0.55) } else { ink })
                .nowrap(),
        );
    if !disabled {
        btn = btn
            .hover_fill(Color::srgb(0xff744b))
            .focusable(true)
            .focus_ring(1.5, 1.0, k.c.border_focus)
            .cursor(Cursor::Pointer)
            .on_press(prepare);
    }
    btn
}

pub(super) fn actions(report: &RecapReport, k: &Kit) -> El {
    let mut actions = row().gap(12.0).center_y();
    if report.work.ratio().is_some()
        && let RecapUsage::Ready(usage) = &report.usage
        && !usage.buckets.is_empty()
    {
        actions = actions.child(crate::ui::theme::segmented(
            "weekly-share-kind",
            &[
                ("share-time", "Hours", true),
                ("share-tokens", "Tokens", false),
            ],
            report.share_time,
            |s, time, _| {
                if let Some(report) = &mut s.recaps.report {
                    report.share_time = time;
                    prepare(s);
                }
            },
            k,
        ));
    }
    actions.child(
        small_button("weekly-share-back", "Back to recap", ButtonVariant::Ghost)
            .leading_with(|c| icon(&ICON_ARROW_LEFT, 14.0).color(c))
            .on_press(|s: &mut AppState| {
                if let Some(report) = &mut s.recaps.report {
                    report.share = None;
                }
            })
            .build(k),
    )
}

fn ready(s: &mut AppState) -> Option<&mut ShareImage> {
    match s.recaps.report.as_mut()?.share.as_mut()? {
        SharePreview::Ready(image) => Some(image),
        _ => None,
    }
}

fn copy(s: &mut AppState, tx: &mut Tx) {
    let Some(image) = ready(s) else { return };
    let content = ClipboardContent::new("").with_image(image.png.clone());
    tx.copy_rich_then(content, |s: &mut AppState, result, _| {
        if let Some(image) = ready(s) {
            image.message = Some(if result.is_ok() {
                "Image copied. Paste it into your post."
            } else {
                "Couldn’t copy the image. Try saving it instead."
            });
        }
    });
}

fn post_on_x(s: &mut AppState, tx: &mut Tx) {
    let Some(report) = &s.recaps.report else {
        return;
    };
    let url = card::Week::new(s, report).x_intent_url();
    let Some(image) = ready(s) else { return };
    let content = ClipboardContent::new("").with_image(image.png.clone());
    tx.copy_rich_then(content, move |s: &mut AppState, result, _| {
        open_external_url(&url);
        if let Some(image) = ready(s) {
            image.message = Some(if result.is_ok() {
                "Image copied & X opened — press ⌘V in your post."
            } else {
                "X opened — save the PNG to attach your ticket."
            });
        }
    });
}

fn save(s: &mut AppState, tx: &mut Tx) {
    let Some(report) = &s.recaps.report else {
        return;
    };
    let Some(SharePreview::Ready(image)) = &report.share else {
        return;
    };
    let png = image.png.clone();
    let options = FileDialogOptions {
        title: "Save weekly recap".into(),
        file_name: Some(format!(
            "r3-week-{}-{}.png",
            report.first,
            if report.share_time && report.work.ratio().is_some() {
                "hours"
            } else {
                "activity"
            }
        )),
        ..Default::default()
    }
    .filter("PNG image", &["png"]);
    tx.save_file(options, move |s: &mut AppState, answer, _| {
        let message = match answer {
            Ok(None) => return,
            Ok(Some(path)) if std::fs::write(&path, png.png()).is_ok() => "Image saved.",
            _ => "Couldn’t save the image. Try another location.",
        };
        if let Some(image) = ready(s) {
            image.message = Some(message);
        }
    });
}

pub(super) fn view(preview: &SharePreview, k: &Kit) -> El {
    match preview {
        SharePreview::Rendering(_) => centered_status(
            Some(loading_spinner(14.0, k.c.text_muted)),
            "Preparing image…",
            None,
            None,
            k,
        )
        .h(BODY_H)
        .py(0.0),
        SharePreview::Failed => centered_status(
            None,
            "Couldn’t create the image.",
            None,
            Some(Button::new("Try again").on_press(prepare).build(k)),
            k,
        )
        .h(BODY_H)
        .py(0.0),
        SharePreview::Ready(image) => col()
            .w_full()
            .h(BODY_H)
            .items_center()
            .gap(14.0)
            .pt(4.0)
            .pb(16.0)
            .child(
                el().key("weekly-share-image")
                    .size(PREVIEW.0, PREVIEW.1)
                    .pixels(&image.preview),
            )
            .child(
                row()
                    .w(PREVIEW.0)
                    .center_y()
                    .gap(9.0)
                    .child(
                        text(image.message.unwrap_or(
                            "Project names, thread titles and costs are hidden.",
                        ))
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .wrap(),
                    )
                    .child(
                        Button::new("Save PNG…")
                            .variant(ButtonVariant::Outline)
                            .on_press(save)
                            .build(k)
                            .key("weekly-share-save"),
                    )
                    .child(
                        Button::new("Copy image")
                            .variant(ButtonVariant::Outline)
                            .leading_with(|c| icon(&ICON_COPY, 14.0).color(c))
                            .on_press(copy)
                            .build(k)
                            .key("weekly-share-copy"),
                    )
                    .child(
                        Button::new("Post on X")
                            .variant(ButtonVariant::Contrast)
                            .leading_with(|c| icon(&ICON_ARROW_UP_RIGHT, 13.0).color(c))
                            .on_press(post_on_x)
                            .build(k)
                            .key("weekly-share-x"),
                    ),
            ),
    }
}
