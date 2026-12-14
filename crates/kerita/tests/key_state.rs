//! Key state on the crate's own KEL: what an accepted event leaves for the layers above, and
//! events no KEL of the corpus carries.

mod support;

#[path = "support/crate_kels.rs"]
mod crate_kels;

use kerita::event::{Draft, Event, Ilk, Limits};
use kerita::message::Message;
use kerita::primitive::{IndexedSignature, Refusal};
use kerita::state::{Context, KeyState, Slot, Verdict, fold};

const LIMITS: Limits = Limits {
    body: 16_384,
    list: 384,
    attachments: 4_096,
};

/// The identity KEL as the crate writes it, its accepted events alone: inception, rotation 1,
/// rotation 2 with both signers and rotation 3 receipted by the witnesses of the list it sets.
fn identity() -> Result<Vec<Message>, String> {
    let case = crate_kels::cases()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| c.name == "identity")
        .ok_or("no case identity")?;
    let messages: Vec<Message> = case
        .steps
        .into_iter()
        .filter_map(crate_kels::Step::message)
        .collect();
    let identity = messages
        .first()
        .ok_or("no inception")?
        .event()
        .prefix()
        .clone();
    let own: Vec<Message> = messages
        .into_iter()
        .filter(|m| m.event().prefix() == &identity)
        .collect();
    [0, 1, 3, 5]
        .iter()
        .map(|&n| own.get(n).cloned().ok_or_else(|| format!("no message {n}")))
        .collect()
}

fn folded(messages: &[Message]) -> Result<KeyState, Verdict> {
    fold(messages, &[]).map(|(state, _)| state)
}

/// An accepted event names each key that signed it once, with the prior next-key slot a rotation's
/// signature exposed — and the slot it exposed alone, though a relay attaches copies re-encoded to
/// claim other slots: rotation 3's laptop signature claiming the paper's slot 2 claims nothing.
#[test]
fn an_accepted_event_names_each_signing_slot_once_with_what_it_exposed() {
    let kel = identity().unwrap();
    assert_eq!(
        folded(&kel[..1]).unwrap().signers(),
        [Slot {
            index: 0,
            exposed: None
        }],
        "an inception exposes no slot"
    );
    assert_eq!(
        folded(&kel[..3]).unwrap().signers(),
        [
            Slot {
                index: 0,
                exposed: Some(1)
            },
            Slot {
                index: 1,
                exposed: Some(0)
            }
        ],
        "rotation 2: the laptop at the slot it was committed in, the phone at its own"
    );

    let rotation = kel[3].clone();
    assert_eq!(
        rotation.signatures().len(),
        2,
        "the laptop's and the phone's"
    );
    let (laptop, phone) = (&rotation.signatures()[0], &rotation.signatures()[1]);
    let key = rotation.event().keys()[0].clone();
    let claim = IndexedSignature::new(&key, 0, Some(2), laptop.raw()).unwrap();
    // The relay puts its copy first, so the genuine signature at that index comes after it.
    let relayed = rotation
        .witness_signatures()
        .iter()
        .fold(Message::new(rotation.event().clone()), |m, w| {
            m.witnessed(w.clone())
        })
        .with_signature(claim)
        .with_signature(laptop.clone())
        .with_signature(phone.clone())
        .with_signature(phone.clone());
    let mut kel = kel;
    kel[3] = relayed;
    assert_eq!(
        folded(&kel).unwrap().signers(),
        [
            Slot {
                index: 0,
                exposed: Some(0)
            },
            Slot {
                index: 1,
                exposed: Some(1)
            }
        ]
    );
}

/// An event ahead of its prior waits for it, naming its sequence number, and is accepted given
/// again once the prior is: rotation 3 at key state 1 waits for 2, then follows rotation 2.
#[test]
fn an_event_ahead_of_its_prior_waits_for_it() {
    let kel = identity().unwrap();
    let (state, mut events) = fold(&kel[..2], &[]).unwrap();
    let given = |state: &KeyState, events: &[Event], message: &Message| {
        KeyState::accept(
            Some(state),
            message,
            Context {
                accepted: events,
                ..Context::default()
            },
        )
    };
    assert_eq!(
        given(&state, &events, &kel[3]),
        Err(Verdict::AwaitingPrior { sn: 2 })
    );
    let state = given(&state, &events, &kel[2]).unwrap();
    assert_eq!(state.sn(), 2);
    events.push(kel[2].event().clone());
    let state = given(&state, &events, &kel[3]).unwrap();
    assert_eq!(state.sn(), 3);
}

/// An event of an AID without key state that is no inception waits for the inception at sequence
/// number 0, whatever its own: rotation 1, and an interaction event at 0.
#[test]
fn an_event_before_its_inception_waits_for_it() {
    let kel = identity().unwrap();
    let icp = kel[0].event();
    let interaction = Event::build(
        Ilk::Interaction,
        Draft {
            prefix: Some(icp.prefix().clone()),
            sn: 0,
            prior: Some(icp.said().clone()),
            ..Draft::default()
        },
    )
    .unwrap();
    for message in [kel[1].clone(), Message::new(interaction)] {
        assert_eq!(
            KeyState::accept(None, &message, Context::default()),
            Err(Verdict::AwaitingPrior { sn: 0 }),
            "{} at {}",
            message.event().ilk().tag(),
            message.event().sn()
        );
    }
}

/// An event naming another AID than the key state it is given to is refused at any position: at
/// the next one, though it follows that key state's latest event and is signed by the key that
/// event committed to; at one the key state has taken; and ahead of the next one.
#[test]
fn an_event_of_another_aid_is_refused() {
    let (icp, foreign) = crate_kels::foreign_rotation().unwrap();
    let identity = identity().unwrap();
    for (kel, message, position) in [
        (std::slice::from_ref(&icp), &foreign, "the next"),
        (&identity[..3], &foreign, "a taken"),
        (std::slice::from_ref(&icp), &identity[3], "a later"),
    ] {
        let (state, events) = fold(kel, &[]).unwrap();
        let verdict = KeyState::accept(
            Some(&state),
            message,
            Context {
                accepted: &events,
                ..Context::default()
            },
        );
        assert!(
            matches!(verdict, Err(Verdict::Refused(Refusal::Invalid(_)))),
            "{position} position: {verdict:?}"
        );
    }
}

/// A receipt given as an event of a KEL is refused as invalid: the receipt is of the subset, its
/// place is not a KEL.
#[test]
fn a_receipt_given_as_an_event_is_refused() {
    let receipt = "-FAb0OKERICAACAAXrctENcf5ii15MsVCx7wxKi4muIodYJULhkOaEbvbz4cF3d4ENcf5ii15MsVCx7wxKi4muIodYJULhkOaEbvbz4cF3d4MAAA";
    let (message, _) = Message::read(receipt.as_bytes(), &LIMITS).unwrap();
    let verdict = KeyState::accept(None, &message, Context::default());
    assert!(
        matches!(verdict, Err(Verdict::Refused(Refusal::Invalid(_)))),
        "{verdict:?}"
    );
}
