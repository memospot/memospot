use super::super::*;

#[test]
fn paste_tokens_are_scoped_per_webview_label() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();
    let first = "a".repeat(32);
    let second = "b".repeat(32);

    // WHEN tokens are stored for two labels
    state.store_token("main", first.clone(), 1);
    state.store_token("settings", second.clone(), 2);

    // THEN each label reads its own token
    assert_eq!(state.token_for("main"), Some((first, 1)));
    assert_eq!(state.token_for("settings"), Some((second.clone(), 2)));

    // AND overwriting one label leaves the other alone
    let third = "c".repeat(32);
    state.store_token("main", third.clone(), 3);
    assert_eq!(state.token_for("main"), Some((third, 3)));
    assert_eq!(state.token_for("settings"), Some((second, 2)));

    // AND removing one label forgets only that token
    state.remove("main");
    assert_eq!(state.token_for("main"), None);
    assert!(state.token_for("settings").is_some());
}

#[test]
fn paste_single_flight_releases_on_drop() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();

    // WHEN a claim is held for one label
    let guard = state.try_acquire("main").expect("first claim should hold");

    // THEN a second claim for the same label fails while another label succeeds
    assert!(state.try_acquire("main").is_none());
    let _other = state
        .try_acquire("settings")
        .expect("other labels are independent");

    // AND dropping the guard frees the slot
    drop(guard);
    assert!(state.try_acquire("main").is_some());
}

#[test]
fn paste_epoch_increases_monotonically() {
    // GIVEN a fresh paste state
    let state = PasteImageState::default();

    // WHEN epochs are minted THEN each exceeds the last, starting at 1
    let first = state.next_epoch();
    let second = state.next_epoch();
    assert_eq!(first, 1);
    assert!(second > first);
}
