// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quit and stop (design section 3.2, O12 A and O16; contract section 8 rule 5).
//!
//! A pure answer from two facts: whether a notice applies to the session, and the account's
//! managed DNS link, which P1 supplies. P0 has no link and passes `None`, so in P0 the answer
//! follows the notice alone.

#![deny(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

/// The account's DNS link, from the node's last trusted answer (design section 3.2). P1 supplies
/// it; P0 passes no link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkFacts {
    /// `link.managed` is true (a `pending` link counts as managed, and a lost link on a managed profile stays managed).
    pub managed: bool,
    /// `link.userMayStopDns` is true: the node's allowance, taken only from a trusted answer.
    pub user_may_stop_dns: bool,
}

/// What the tray offers in its menu for stopping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stops {
    /// Quit of the program is offered.
    pub quit_program: bool,
    /// The DNS part may be stopped by the user. Never the notice.
    pub stop_dns_part: bool,
}

/// The four cases of design section 3.2, from the notice and the link:
///
/// 1. A notice applies and the account holds no managed link: no quit, and no stop of the DNS part.
/// 2. A notice applies, the link is managed and `user_may_stop_dns` is true: no quit, but the DNS part may be stopped.
/// 3. No notice applies and the link is managed: no quit, and the DNS part may be stopped only with the allowance.
/// 4. Neither a notice nor a managed link: Quit of the program is offered.
///
/// The notice part is never stopped by the user. `notice_applies` is true while the notice part
/// is on, including when it has yielded in this session (O16).
pub fn stops(notice_applies: bool, link: Option<LinkFacts>) -> Stops {
    let managed = link.is_some_and(|facts| facts.managed);
    let allowed = managed && link.is_some_and(|facts| facts.user_may_stop_dns);
    Stops {
        quit_program: !notice_applies && !managed,
        stop_dns_part: allowed,
    }
}
