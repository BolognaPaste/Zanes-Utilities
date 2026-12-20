//! One module per screen.

pub mod chat;
pub mod crash;
pub mod dialog;
pub mod drivers;
pub mod fmhy;
pub mod history;
pub mod home;
pub mod library;
pub mod lock;
pub mod media;
pub mod optimizer;
pub mod phone;
pub mod profile;
pub mod settings;
pub mod shred;
pub mod ssh;
pub mod vault;
pub mod web_games;

use eframe::egui::{RichText, Ui};
use zanes_utilities::crash::Severity;
use zanes_utilities::history::SavedFinding;

use crate::theme;

/// The colour a finding of this level is drawn in.
pub fn severity_color(severity: Severity) -> eframe::egui::Color32 {
    match severity {
        Severity::High => theme::pal().bad,
        Severity::Medium => theme::pal().warn,
        Severity::Low => theme::pal().alt,
    }
}

/// A finding's title with its level tag on the right, in a box with the level's colour down the side.
pub fn finding_box(ui: &mut Ui, severity: Severity, title: &str, body: impl FnOnce(&mut Ui)) {
    let shown = theme::inset().show(ui, |ui| {
        ui.set_width(ui.available_width());
        theme::split_row(
            ui,
            |ui| {
                ui.label(theme::strong(title).size(15.0));
            },
            |ui| {
                theme::tag(ui, severity.label(), severity_color(severity));
            },
        );
        body(ui);
    });
    theme::accent_bar(ui, shown.response.rect, severity_color(severity));
}

/// A saved finding: title, level and the first line of evidence.
pub fn saved_finding(ui: &mut Ui, finding: &SavedFinding) {
    finding_box(ui, finding.s, &finding.t, |ui| {
        if !finding.e.is_empty() {
            theme::code_block(ui, &finding.e);
        }
    });
}

/// The centred card a page shows before there is anything to show.
pub fn hero(ui: &mut Ui, title: &str, text: &str, more: impl FnOnce(&mut Ui)) {
    theme::card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.add_space(6.0);
            let shown = theme::fx::decode(ui, "hero", title);
            ui.label(RichText::new(shown).font(eframe::egui::FontId::new(22.0, theme::display())));
            ui.label(theme::muted(text));
            ui.add_space(4.0);
            more(ui);
            ui.add_space(4.0);
        });
    });
}

/// A password being typed. The text is wiped from memory when the field is cleared or dropped.
#[derive(Default)]
pub struct Secret {
    pub text: zeroize::Zeroizing<String>,
    shown: bool,
}

impl Secret {
    /// Hands over the typed text and empties the field.
    pub fn take(&mut self) -> zeroize::Zeroizing<String> {
        std::mem::take(&mut self.text)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The field, with a Show/Hide button after it.
    pub fn edit(&mut self, ui: &mut Ui, hint: &str, enabled: bool) -> eframe::egui::Response {
        use eframe::egui::{Button, TextEdit, vec2};
        // The button gets a fixed width that fits "Show" and "Hide" with the theme's padding, and the field takes exactly
        // what is left. (Reserving less made each row overflow and push the card wider.)
        const BUTTON: f32 = 72.0;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - BUTTON - ui.spacing().item_spacing.x).max(40.0);
            let field = TextEdit::singleline(&mut *self.text).password(!self.shown).hint_text(hint.to_owned()).desired_width(width);
            let response = ui.add_enabled(enabled, field);
            // egui keeps an undo history for every text field, password fields included, so Ctrl+Z could bring back a
            // password the app already took and cleared. A password field never needs undo, so the history is wiped.
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), response.id) {
                state.clear_undoer();
                TextEdit::store_state(ui.ctx(), response.id, state);
            }
            if ui.add_enabled(enabled, Button::new(if self.shown { "Hide" } else { "Show" }).min_size(vec2(BUTTON, 0.0))).clicked() {
                self.shown = !self.shown;
            }
            response
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::accesskit::Role;
    use eframe::egui::{Key, Modifiers};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::Secret;

    /// A used password must not come back: once the field has been emptied, Ctrl+Z has nothing to restore.
    #[test]
    fn undo_cannot_bring_back_a_used_password() {
        let mut harness = Harness::builder().with_size([500.0, 120.0]).with_accessibility_check(false).build_ui_state(
            |ui, secret: &mut Secret| {
                secret.edit(ui, "Password", true);
            },
            Secret::default(),
        );
        harness.run_steps(2);
        harness.get_by_role(Role::PasswordInput).focus();
        harness.run_steps(2);
        harness.get_by_role(Role::PasswordInput).type_text("open sesame");
        // A couple of seconds pass with the password typed, long enough for egui to keep an undo point.
        harness.run_steps(200);
        assert_eq!(*harness.state().text, "open sesame");

        // The app takes the password to check it, which empties the field.
        let taken = harness.state_mut().take();
        assert_eq!(*taken, "open sesame");
        harness.run_steps(200);

        harness.get_by_role(Role::PasswordInput).focus();
        harness.run_steps(2);
        for press in 1..=3 {
            harness.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            harness.run_steps(2);
            assert!(!harness.state().text.contains("sesame"), "Ctrl+Z press {press} brought the password back");
        }
    }
}
