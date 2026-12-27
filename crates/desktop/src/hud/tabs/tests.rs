use super::*;

const NONE: Marks = [false; COUNT];

fn marks(tabs: &[usize]) -> Marks {
    std::array::from_fn(|i| tabs.contains(&i))
}

fn power(key: &str, remaining: u32, ready: bool) -> SupportView {
    SupportView {
        key: key.into(),
        kind: "test",
        icon: String::new(),
        remaining,
        total: 100,
        ready,
        paused: false,
    }
}

#[test]
fn only_the_first_item_of_an_empty_sidebar_opens_its_tab() {
    let mut tabs = Tabs::default();
    assert_eq!(tabs.refresh(NONE, 0, || Some(3)), 0);
    // A barracks, then a construction yard and a war factory.
    assert_eq!(tabs.refresh(marks(&[2]), 0, || Some(2)), 2);
    assert_eq!(tabs.refresh(marks(&[0, 1, 2]), 2, || Some(0)), 2);
    assert_eq!(tabs.refresh(marks(&[0, 1, 2, 3]), 2, || Some(0)), 2);
}

#[test]
fn a_new_game_opens_the_tab_of_the_first_factory_and_else_the_leftmost_one() {
    let full = marks(&[0, 2, 3]);
    assert_eq!(Tabs::default().refresh(full, 0, || Some(3)), 3);
    assert_eq!(Tabs::default().refresh(full, 1, || None), 0);
    // This factory has nothing to offer.
    assert_eq!(Tabs::default().refresh(marks(&[2, 3]), 0, || Some(0)), 2);
}

#[test]
fn a_tab_that_runs_empty_opens_the_leftmost_one_with_items() {
    let mut tabs = Tabs::default();
    tabs.refresh(marks(&[0, 1, 2, 3]), 0, || Some(0));
    // The barracks is lost while the player looks at the vehicles.
    assert_eq!(tabs.refresh(marks(&[0, 3]), 3, || None), 0);
    assert_eq!(tabs.refresh(marks(&[3]), 0, || None), 3);
    // Nothing is left. The empty tab stays open until something new arrives.
    assert_eq!(tabs.refresh(NONE, 3, || None), 3);
    assert_eq!(tabs.refresh(marks(&[0]), 3, || Some(0)), 0);
}

#[test]
fn tabs_that_empty_in_one_step_are_cleared_from_left_to_right() {
    let mut tabs = Tabs::default();
    tabs.refresh(marks(&[0, 1, 2]), 0, || Some(0));
    assert_eq!(tabs.refresh(NONE, 0, || None), 2);
    tabs.refresh(marks(&[2]), 2, || Some(2));
    // The replacement is there before the old items go.
    assert_eq!(tabs.refresh(marks(&[0]), 2, || None), 0);
}

#[test]
fn the_sheet_shows_empty_open_and_flashing_tabs() {
    let mut tabs = Tabs::default();
    tabs.refresh(marks(&[1, 2]), 1, || Some(1));
    let frames = |tabs: &Tabs, tick| [0, 1, 2, 3].map(|tab| tabs.frame(tab, 2, tick));
    assert_eq!(frames(&tabs, 0), [2, 0, 1, 2]);
    // Ready since step 181. The tab first changes in step 199.
    let mut seen = Vec::new();
    for tick in 181..240 {
        tabs.set_ready(marks(&[1]), tick);
        if frames(&tabs, tick)[1] == 3 {
            seen.push(tick);
        }
    }
    let expected: Vec<u32> = (199..209).chain(219..229).chain(239..240).collect();
    assert_eq!(seen, expected);
    assert_eq!(tabs.frame(1, 1, 199), 4);
    tabs.set_ready(NONE, 240);
    assert_eq!(frames(&tabs, 240), [2, 0, 1, 2]);
}

#[test]
fn a_tab_can_begin_to_flash_in_its_dark_look() {
    let mut tabs = Tabs::default();
    tabs.refresh(marks(&[1]), 0, || None);
    tabs.set_ready(marks(&[1]), 91);
    assert_eq!(tabs.frame(1, 0, 91), 3);
    assert_eq!(tabs.frame(1, 0, 108), 3);
    assert_eq!(tabs.frame(1, 0, 109), 0);
}

#[test]
fn a_power_can_limit_how_long_its_tab_flashes() {
    let steps = |key: &str| match key {
        "PLANE" => 120,
        "NEVER" => 0,
        _ => -1,
    };
    let mut tabs = Tabs::default();
    let plane = [power("PLANE", 0, true)];
    assert!(!tabs.power_ready(&[power("PLANE", 5, false)], 95, steps));
    assert!(tabs.power_ready(&plane, 100, steps));
    assert!(tabs.power_ready(&plane, 219, steps));
    assert!(!tabs.power_ready(&plane, 220, steps));
    // An outage does not start the time again. The next charge does.
    assert!(!tabs.power_ready(&[power("PLANE", 0, false)], 230, steps));
    assert!(!tabs.power_ready(&plane, 231, steps));
    assert!(!tabs.power_ready(&[power("PLANE", 90, false)], 240, steps));
    assert!(tabs.power_ready(&plane, 330, steps));
    assert!(!tabs.power_ready(&[power("NEVER", 0, true)], 340, steps));
    assert!(tabs.power_ready(&[power("NUKE", 0, true)], 9000, steps));
}
