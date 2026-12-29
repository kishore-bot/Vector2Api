use super::{catalogue, config, routes};
use crate::card;
use crate::catalogue::Catalogue;

#[test]
fn only_named_routes_of_the_right_kind_are_offered() {
    for (agents, reads, writes) in [
        (&["Help.gone"][..], &[][..], &[][..]),
        // A plain command is no agent, and an agent is no plain operation.
        (&["Orders.cancel"][..], &[][..], &[][..]),
        (&[][..], &[][..], &["Help.ask"][..]),
        (&[][..], &["Orders.cancel"][..], &[][..]),
        (&[][..], &["Orders.watch"][..], &[][..]),
    ] {
        let config = config(agents, reads, writes).expect("settings");
        assert!(Catalogue::new(&config, &routes()).is_err(), "{agents:?} {reads:?} {writes:?}");
    }
    assert!(config(&["Help.ask"], &["Help.ask"], &[]).is_err());
}

#[test]
fn the_card_shows_nothing_of_the_inside() {
    let config = config(&["Help.ask"], &["Orders.get"], &[]).expect("settings");
    let skills = Catalogue::new(&config, &routes()).expect("catalogue");
    let card = String::from_utf8(card::build(&config, &skills)).expect("utf-8");
    assert!(card.contains("Help.ask") && card.contains("Orders.get") && card.contains("\"protocolVersion\":\"1.0\""));
    for inside in ["Secret.ask", "Orders.cancel", "Orders.watch", "\"help\"", "instruct", "profile", "model", "/x"] {
        assert!(!card.contains(inside), "{inside} is on the card");
    }
    assert_eq!(catalogue().skills.len(), 3);
}
