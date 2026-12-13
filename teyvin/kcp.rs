//! Teyvin Compagnon : remet dans l'ordre les messages du jeu, sans rester bloqué sur un segment perdu.
//!
//! Remplace `src/kcp.rs` du moteur (voir apply.py), avec la même interface. Le moteur passait les segments captés à une
//! vraie pile KCP, qui attend chaque segment manquant avant de livrer la suite. Mais le compagnon ne fait qu'écouter :
//! un segment que la capture de Windows a laissé passer (rafale de messages, machine chargée) a bien été reçu par le
//! jeu, qui ne le redemande jamais. La pile attendait donc pour toujours, et plus aucun message du serveur n'arrivait
//! jusqu'à la reconnexion suivante (retour d'un joueur le 13/12/2026 : quantités figées pendant l'artisanat, alors que
//! les messages envoyés par le jeu, eux, passaient encore).
//!
//! Ici, un trou qui dure plus de `GAP_WAIT` (ou trop de segments en attente derrière lui) est sauté : on perd le
//! message qui contenait le segment manquant, et rien d'autre. Chaque message est chiffré à part : la suite se lit
//! normalement.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tracing::{error, info, warn};

/// Taille de l'en-tête d'un segment KCP (après le retrait des 4 octets propres au jeu).
pub(crate) const KCP_OVERHEAD: usize = 24;
/// En-tête d'un segment tel que le jeu l'envoie.
const HEADER: usize = 32;
/// Segment qui porte des données (les autres : accusés de réception, fenêtre).
const CMD_PUSH: u8 = 81;
/// Le jeu renvoie un segment perdu en quelques centaines de millisecondes : au-delà, la capture l'a manqué.
const GAP_WAIT: Duration = Duration::from_secs(2);
/// Segments en attente derrière un trou avant de le sauter sans attendre (une grosse rafale).
const GAP_MAX: usize = 512;

pub(crate) struct KcpSniffer {
    conv_id: u32,
    /// Prochain segment attendu.
    next_sn: u32,
    /// Segments arrivés en avance : leur numéro, leur rang dans le message (0 = dernier morceau) et leurs données.
    pending: BTreeMap<u32, (u8, Vec<u8>)>,
    /// Morceaux du message en cours.
    partial: Vec<u8>,
    /// Après un trou sauté, on ne sait pas où commence le message suivant : on jette jusqu'à une fin de message.
    resync: bool,
    /// Depuis quand le segment attendu manque, alors que d'autres sont arrivés après lui.
    gap_since: Option<Instant>,
}

impl KcpSniffer {
    pub fn try_new(segment: &[u8]) -> Option<Self> {
        validate_kcp_segment(segment).map(Self::new).or_else(|| {
            error!("could not create new kcp instance");
            None
        })
    }

    fn new(conv_id: u32) -> Self {
        info!("new connection, created new kcp instance");
        KcpSniffer {
            conv_id,
            next_sn: 0,
            pending: BTreeMap::new(),
            partial: Vec::new(),
            resync: false,
            gap_since: None,
        }
    }

    pub fn receive_segments(&mut self, segments: &[u8]) -> Vec<Vec<u8>> {
        self.receive_at(segments, Instant::now())
    }

    fn receive_at(&mut self, segments: &[u8], now: Instant) -> Vec<Vec<u8>> {
        let Some(conv_id) = validate_kcp_segment(segments) else {
            return Vec::new();
        };
        if conv_id != self.conv_id {
            warn!(expected = self.conv_id, "packet did not belong to conversation");
            return Vec::new();
        }

        for segment in split_segments(segments) {
            if segment.cmd != CMD_PUSH || before(segment.sn, self.next_sn) {
                continue; // accusé de réception, ou segment déjà livré (renvoyé par le jeu)
            }
            self.pending.entry(segment.sn).or_insert((segment.frg, segment.data));
        }

        let (mut messages, start) = (Vec::new(), self.next_sn);
        self.deliver(&mut messages);
        if self.pending.is_empty() || self.next_sn != start {
            // Plus de trou, ou la suite a avancé : le délai repart de zéro
            self.gap_since = (!self.pending.is_empty()).then_some(now);
        } else {
            let since = *self.gap_since.get_or_insert(now);
            if now.duration_since(since) >= GAP_WAIT || self.pending.len() > GAP_MAX {
                self.skip_gap();
                self.deliver(&mut messages);
                self.gap_since = (!self.pending.is_empty()).then_some(now);
            }
        }
        messages
    }

    /// Livre les messages complets dans l'ordre, tant que les segments se suivent.
    fn deliver(&mut self, messages: &mut Vec<Vec<u8>>) {
        while let Some((frg, data)) = self.pending.remove(&self.next_sn) {
            self.next_sn = self.next_sn.wrapping_add(1);
            if self.resync {
                // Fin d'un message commencé avant le trou : le suivant commence juste après
                self.resync = frg != 0;
                continue;
            }
            self.partial.extend_from_slice(&data);
            if frg == 0 {
                messages.push(std::mem::take(&mut self.partial));
            }
        }
    }

    /// Abandonne le segment manquant (et le message qui le contenait) pour reprendre au premier segment arrivé après.
    fn skip_gap(&mut self) {
        let Some(&first) = self.pending.keys().next() else {
            return;
        };
        warn!(
            "Teyvin : {} segment(s) jamais captés, on passe à la suite",
            first.wrapping_sub(self.next_sn)
        );
        self.next_sn = first;
        self.partial.clear();
        self.resync = true;
    }
}

/// `a` vient avant `b` (numéros de segment, avec retour à zéro).
fn before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

fn validate_kcp_segment(payload: &[u8]) -> Option<u32> {
    if payload.len() <= KCP_OVERHEAD {
        warn!(len = payload.len(), "kcp header was too short");
        return None;
    }
    Some(u32::from_le_bytes(payload[0..4].try_into().ok()?))
}

struct Segment {
    cmd: u8,
    frg: u8,
    sn: u32,
    data: Vec<u8>,
}

/// Les segments d'un paquet UDP, lus comme le moteur : l'en-tête KCP avec 4 octets propres au jeu après le numéro de
/// conversation et 4 autres après la longueur, soit 32 octets avant les données. Un paquet tronqué s'arrête au dernier
/// segment complet (le moteur plantait sur une longueur incohérente).
fn split_segments(data: &[u8]) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut i = 0;
    while let Some(header) = data.get(i..i + HEADER) {
        let le = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
        let len = le(24) as usize;
        let Some(content) = data.get(i + HEADER..i + HEADER + len) else {
            warn!("Teyvin : segment tronqué, ignoré");
            break;
        };
        segments.push(Segment {
            cmd: header[8],
            frg: header[9],
            sn: le(16),
            data: content.to_vec(),
        });
        i += HEADER + len;
    }
    segments
}

#[cfg(test)]
mod teyvin_tests {
    use super::*;

    const CONV: u32 = 7;

    /// Un segment de données tel que le jeu l'envoie (en-tête de 32 octets).
    fn seg(sn: u32, frg: u8, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(CONV.to_le_bytes());
        out.extend([0u8; 4]); // octets propres au jeu
        out.extend([CMD_PUSH, frg, 0, 1]);
        out.extend(0u32.to_le_bytes()); // ts
        out.extend(sn.to_le_bytes());
        out.extend(0u32.to_le_bytes()); // una
        out.extend((data.len() as u32).to_le_bytes());
        out.extend([0u8; 4]); // octets propres au jeu
        out.extend(data);
        out
    }

    fn sniffer() -> KcpSniffer {
        KcpSniffer::try_new(&seg(0, 0, b"x")).unwrap()
    }

    #[test]
    fn delivers_messages_in_order() {
        let (mut k, t) = (sniffer(), Instant::now());
        assert_eq!(k.receive_at(&seg(0, 0, b"a"), t), vec![b"a".to_vec()]);
        // Message en deux morceaux, arrivés dans le désordre, puis un renvoi déjà livré
        assert!(k.receive_at(&seg(2, 0, b"c"), t).is_empty());
        assert_eq!(k.receive_at(&seg(1, 1, b"b"), t), vec![b"bc".to_vec()]);
        assert!(k.receive_at(&seg(1, 1, b"b"), t).is_empty());
        // Plusieurs segments dans un même paquet
        let both = [seg(3, 0, b"d"), seg(4, 0, b"e")].concat();
        assert_eq!(k.receive_at(&both, t), vec![b"d".to_vec(), b"e".to_vec()]);
    }

    #[test]
    fn waits_a_little_for_a_late_segment() {
        let (mut k, t) = (sniffer(), Instant::now());
        assert!(k.receive_at(&seg(1, 0, b"b"), t).is_empty());
        assert!(k.receive_at(&seg(2, 0, b"c"), t + Duration::from_millis(500)).is_empty());
        let late = k.receive_at(&seg(0, 0, b"a"), t + Duration::from_millis(800));
        assert_eq!(late, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
    }

    #[test]
    fn skips_a_segment_the_capture_missed() {
        let (mut k, t) = (sniffer(), Instant::now());
        // Segment 0 jamais capté (dernier morceau d'un message), la suite arrive
        assert!(k.receive_at(&seg(1, 0, b"b"), t).is_empty());
        let after = k.receive_at(&seg(2, 0, b"c"), t + GAP_WAIT);
        // On ne sait pas si 1 commence un message : jeté par prudence, puis tout repart
        assert_eq!(after, vec![b"c".to_vec()]);
        assert_eq!(k.receive_at(&seg(3, 0, b"d"), t + GAP_WAIT), vec![b"d".to_vec()]);
        // Le segment perdu, renvoyé trop tard, ne revient pas
        assert!(k.receive_at(&seg(0, 0, b"a"), t + GAP_WAIT).is_empty());
    }

    #[test]
    fn drops_only_the_message_with_the_missing_piece() {
        let (mut k, t) = (sniffer(), Instant::now());
        assert_eq!(k.receive_at(&seg(0, 0, b"a"), t), vec![b"a".to_vec()]);
        // Message 1-2-3 dont le morceau 2 manque, puis deux messages entiers
        k.receive_at(&seg(1, 2, b"x"), t);
        k.receive_at(&seg(3, 0, b"z"), t);
        k.receive_at(&seg(4, 0, b"e"), t);
        let after = k.receive_at(&seg(5, 1, b"f"), t + GAP_WAIT);
        assert_eq!(after, vec![b"e".to_vec()], "fin du message incomplet jetée, e livré, f attend sa suite");
        assert_eq!(k.receive_at(&seg(6, 0, b"g"), t + GAP_WAIT), vec![b"fg".to_vec()]);
    }

    #[test]
    fn skips_at_once_behind_a_long_burst() {
        let (mut k, t) = (sniffer(), Instant::now());
        let mut got = Vec::new();
        for sn in 1..=(GAP_MAX as u32 + 2) {
            got.extend(k.receive_at(&seg(sn, 0, b"m"), t));
        }
        assert!(!got.is_empty(), "pas besoin d'attendre deux secondes derrière une grosse rafale");
    }

    #[test]
    fn ignores_a_truncated_packet() {
        let mut bad = seg(0, 0, b"abc");
        bad.truncate(bad.len() - 1);
        let mut k = sniffer();
        assert!(k.receive_at(&bad, Instant::now()).is_empty());
    }
}
