//! What the user picks in the model picker before applying it.

use ahi::connection::Setting;
use ahi::picks::Picks;

fn setting(id: &str, model: bool, effort: bool, choices: &[&str]) -> Setting {
    Setting {
        id: id.into(),
        name: id.into(),
        current: choices[0].into(),
        choices: choices.iter().map(|&c| (c.into(), c.into())).collect(),
        model,
        effort,
        toggle: false,
    }
}

fn offered() -> Vec<Setting> {
    vec![
        setting("model", true, false, &["a", "b", "c"]),
        setting("context", false, false, &["32K", "64K"]),
        setting("effort", false, true, &["medium", "high"]),
    ]
}

fn wanted(picks: &Picks) -> Vec<(String, String)> {
    picks.wanted(&offered())
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|&(i, v)| (i.into(), v.into())).collect()
}

#[test]
fn only_what_was_picked_is_wanted_even_when_it_is_what_is_held() {
    let mut picks = Picks::default();
    assert_eq!(wanted(&picks), []);
    picks.pick("model", "a".into(), true);
    assert_eq!(wanted(&picks), pairs(&[("model", "a")]));
}

#[test]
fn a_pick_that_is_no_longer_offered_gives_way_to_what_is_held() {
    let mut picks = Picks::default();
    picks.pick("effort", "max".into(), false);
    assert_eq!(picks.value(&offered()[2]), "medium");
    assert_eq!(wanted(&picks), []);
}

#[test]
fn stepping_the_model_stops_at_either_end_and_says_where_it_is() {
    let mut picks = Picks::default();
    assert_eq!(picks.step_model(&offered(), -1), Some(0));
    assert_eq!(picks.step_model(&offered(), 1), Some(1));
    assert_eq!(picks.step_model(&offered(), 5), Some(2));
    assert_eq!(wanted(&picks), pairs(&[("model", "c")]));
}

#[test]
fn values_change_in_the_effort_until_another_setting_is_highlighted() {
    let settings = offered();
    let mut picks = Picks::default();
    picks.step_value(&settings, 1);
    assert_eq!(wanted(&picks), pairs(&[("effort", "high")]));

    // Past the last setting, the first that is not the model.
    picks.step_row(&settings, 1);
    assert_eq!(picks.row(&settings).unwrap().id, "context");
    picks.step_value(&settings, 1);
    assert_eq!(
        wanted(&picks),
        pairs(&[("context", "64K"), ("effort", "high")])
    );
    picks.step_row(&settings, -1);
    assert_eq!(picks.row(&settings).unwrap().id, "effort");
}

#[test]
fn a_click_highlights_the_setting_it_picks_unless_that_is_the_model() {
    let settings = offered();
    let mut picks = Picks::at(Some("context".into()));
    picks.pick("model", "b".into(), true);
    assert_eq!(picks.row(&settings).unwrap().id, "context");
    picks.pick("effort", "high".into(), false);
    assert_eq!(picks.row(&settings).unwrap().id, "effort");
}
