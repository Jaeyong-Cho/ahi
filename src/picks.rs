//! What the user picks in the model picker before applying it. Independent of GPUI.

use std::collections::HashMap;

use crate::connection::Setting;
use crate::store::ModelDefaults;

#[derive(Default)]
pub struct Picks {
    /// The id of the setting that ←→ change. `None` for the effort.
    row: Option<String>,
    /// By the id of the setting.
    values: HashMap<String, String>,
}

impl Picks {
    /// With the setting of the id `row` highlighted.
    pub fn at(row: Option<String>) -> Self {
        Self {
            row,
            ..Self::default()
        }
    }

    /// What applying gives `setting`: the pick, as long as the Agent offers it.
    pub fn value<'a>(&'a self, setting: &'a Setting) -> &'a str {
        self.values
            .get(&setting.id)
            .filter(|pick| setting.offers(pick))
            .unwrap_or(&setting.current)
    }

    /// What applying asks for. What the user did not pick stays out: `settings` can be older than
    /// an apply that still waits, and would undo it.
    pub fn wanted(&self, settings: &[Setting]) -> ModelDefaults {
        let pairs = settings.iter().filter_map(|s| {
            let pick = self.values.get(&s.id).filter(|pick| s.offers(pick))?;
            Some((s.id.clone(), pick.clone()))
        });
        pairs.collect()
    }

    /// The highlighted setting, of those that are not the model.
    pub fn row<'a>(&self, settings: &'a [Setting]) -> Option<&'a Setting> {
        let rows = || settings.iter().filter(|s| !s.model);
        rows()
            .find(|s| Some(&s.id) == self.row.as_ref())
            .or_else(|| rows().find(|s| s.effort))
            .or_else(|| rows().next())
    }

    /// Picks the choice `by` places from that of `setting`, and stops at either end. Returns where
    /// that is among the choices.
    fn step(&mut self, setting: &Setting, by: isize) -> usize {
        let value = self.value(setting);
        let at = setting.choices.iter().position(|(v, _)| v == value);
        let last = setting.choices.len().saturating_sub(1);
        let to = at.unwrap_or(0).saturating_add_signed(by).min(last);
        if let Some((value, _)) = setting.choices.get(to) {
            self.values.insert(setting.id.clone(), value.clone());
        }
        to
    }

    /// A click picks a value, and moves the highlight to its setting unless that is the model.
    pub fn pick(&mut self, setting: &str, value: String, model: bool) {
        if !model {
            self.row = Some(setting.to_owned());
        }
        self.values.insert(setting.to_owned(), value);
    }

    /// Returns the place of the model picked, for its list to show.
    pub fn step_model(&mut self, settings: &[Setting], by: isize) -> Option<usize> {
        let model = settings.iter().find(|s| s.model)?;
        Some(self.step(model, by))
    }

    pub fn step_value(&mut self, settings: &[Setting], by: isize) {
        if let Some(row) = self.row(settings) {
            self.step(row, by);
        }
    }

    pub fn step_row(&mut self, settings: &[Setting], by: isize) {
        let rows: Vec<&Setting> = settings.iter().filter(|s| !s.model).collect();
        let Some(row) = self.row(settings) else {
            return;
        };
        let at = rows.iter().position(|s| s.id == row.id).unwrap_or(0) as isize;
        let to = (at + by).rem_euclid(rows.len() as isize) as usize;
        self.row = Some(rows[to].id.clone());
    }
}
