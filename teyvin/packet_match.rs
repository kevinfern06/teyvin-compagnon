//! Teyvin Compagnon : reconnaître l'inventaire et les personnages sans connaître les numéros de la version.
//!
//! À chaque version du jeu, les deux paquets changent de numéro de commande, et leur liste de numéro de champ. Le
//! moteur les a en dur : le compagnon ne lit donc plus le compte tant qu'il n'a pas été mis à jour. La forme des
//! éléments, elle, ne bouge pas. On cherche donc la liste à sa forme, et on retient le numéro du premier paquet
//! trouvé : le jeu envoie le compte entier à la connexion, avant toute liste partielle (objets reçus, etc.).
//!
//! En cours de partie, le jeu envoie aussi de petits messages (relevé sur le vrai jeu le 12/12/2026) : chaque objet
//! gagné ou changé avec son nouvel état complet (total d'un matériau, niveau d'un artéfact), et la liste des guid des
//! objets retirés (artéfact sacrifié…). Ils se fusionnent dans l'inventaire de départ, pour un compte à jour en continu.
//! Même chose pour les persos : niveau et élévation (le perso et ses nouvelles propriétés), aptitude montée d'un cran
//! (le perso, l'aptitude et son nouveau niveau). Relevé avec Illuga le 12/12/2026.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};

use protobuf::Message;
use protobuf::UnknownValueRef::{LengthDelimited, Varint};
use tracing::info;

use crate::r#gen::protos::{AvatarInfo, Item, Unk};

/// En dessous, ce n'est pas l'inventaire entier d'un compte (les listes partielles ont la même forme).
const MIN_ITEMS: usize = 50;
/// Une équipe complète : écarte les paquets qui ne décrivent qu'un perso.
const MIN_AVATARS: usize = 4;
/// Évite de décoder les innombrables petits paquets du jeu.
const MIN_BYTES: usize = 500;

static ITEMS_ID: AtomicU16 = AtomicU16::new(0);
static AVATARS_ID: AtomicU16 = AtomicU16::new(0);
/// Le compte dont on suit l'inventaire : les 32 bits hauts des guid de ses objets (son UID), relevés sur l'inventaire
/// complet. Les petits messages ne sont lus qu'ensuite, et seulement pour des objets de ce compte.
static OWNER: AtomicU32 = AtomicU32::new(0);
/// Le serveur a envoyé des messages lisibles depuis la dernière question du compagnon (son voyant « en direct »).
static SERVER_SPOKE: AtomicBool = AtomicBool::new(false);

pub fn server_spoke() {
    SERVER_SPOKE.store(true, Ordering::Relaxed);
}

pub fn take_server_spoke() -> bool {
    SERVER_SPOKE.swap(false, Ordering::Relaxed)
}

/// La plus longue liste d'éléments valides d'un message dont on ignore les numéros de champ.
/// Une liste dont plus d'un élément sur dix n'est pas valide est un autre type de données.
fn longest_list<T: Message>(data: &[u8], valid: impl Fn(&T) -> bool) -> Vec<T> {
    longest_matching_list(data, valid, |_| true)
}

// Classer les listes selon les entrées utilisables après validation de leur structure.
fn longest_matching_list<T: Message>(
    data: &[u8],
    valid: impl Fn(&T) -> bool,
    keep: impl Fn(&T) -> bool,
) -> Vec<T> {
    let Ok(message) = Unk::parse_from_bytes(data) else {
        return Vec::new();
    };
    let mut fields: HashMap<u32, (usize, Vec<T>)> = HashMap::new();
    for (number, value) in message.unknown_fields().iter() {
        let LengthDelimited(bytes) = value else {
            continue;
        };
        let (total, found) = fields.entry(number).or_default();
        *total += 1;
        if let Ok(element) = T::parse_from_bytes(bytes) {
            if valid(&element) {
                found.push(element);
            }
        }
    }
    fields
        .into_values()
        .filter(|(total, found)| found.len() * 10 >= total * 9)
        .map(|(_, mut found)| {
            found.retain(&keep);
            found
        })
        .max_by_key(Vec::len)
        .unwrap_or_default()
}

fn recognize<T: Message>(
    id: u16,
    data: &[u8],
    learned: &AtomicU16,
    min: usize,
    label: &str,
    valid: impl Fn(&T) -> bool,
) -> Option<Vec<T>> {
    let known = learned.load(Ordering::Relaxed);
    if (known != 0 && known != id) || data.len() < MIN_BYTES {
        return None;
    }
    let list = longest_list(data, valid);
    if list.len() < min {
        return None;
    }
    if known == 0 {
        learned.store(id, Ordering::Relaxed);
        info!("Teyvin : paquet {label} reconnu, commande {id}");
    }
    Some(list)
}

fn valid_item(item: &Item) -> bool {
    item.item_id != 0 && item.guid != 0 && item.detail.is_some()
}

/// Niveau du perso (4001) : présent sur tous, absent des paquets qui ressemblent à celui-ci.
fn valid_avatar(avatar: &AvatarInfo) -> bool {
    (10_000_000..11_000_000).contains(&avatar.avatar_id) && avatar.guid != 0 && avatar.prop_map.contains_key(&4001)
}

pub fn items(id: u16, data: &[u8]) -> Option<Vec<Item>> {
    let list = recognize(id, data, &ITEMS_ID, MIN_ITEMS, "inventaire", valid_item)?;
    OWNER.store(owner_of(&list), Ordering::Relaxed);
    Some(list)
}

pub fn avatars(id: u16, data: &[u8]) -> Option<Vec<AvatarInfo>> {
    recognize(id, data, &AVATARS_ID, MIN_AVATARS, "personnages", valid_avatar)
}

fn owner(guid: u64) -> u32 {
    (guid >> 32) as u32
}

/// Le propriétaire le plus fréquent de l'inventaire (tous ses objets ont le même, en pratique).
fn owner_of(items: &[Item]) -> u32 {
    let mut count: HashMap<u32, usize> = HashMap::new();
    for item in items {
        *count.entry(owner(item.guid)).or_default() += 1;
    }
    count.into_iter().max_by_key(|&(_, n)| n).map_or(0, |(o, _)| o)
}

/// Les nombres d'une liste compacte (`repeated uint64`), ou None si ces octets n'en sont pas une.
fn varints(mut bytes: &[u8]) -> Option<Vec<u64>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let (&b, rest) = bytes.split_first()?;
            bytes = rest;
            if shift > 63 {
                return None;
            }
            value |= u64::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        out.push(value);
    }
    Some(out)
}

/// Objets gagnés ou changés (ramassage, matériaux dépensés, arme ou artéfact amélioré, verrou) : chacun arrive avec son
/// nouvel état complet, à mettre à la place de l'ancien. Seulement après l'inventaire complet, et pour les objets du
/// compte : d'autres paquets ont la même forme (objets d'une scène, persos), avec d'autres numéros et propriétaires.
fn changes(id: u16, data: &[u8], full: u16, mine: u32) -> Option<Vec<Item>> {
    if full == 0 || mine == 0 || id == full {
        return None;
    }
    // Le seuil de 90 % porte sur la structure des objets. Une entrée de scène ou
    // d'un autre compte ne doit pas faire perdre les matériaux valides du même lot.
    let list = longest_matching_list(data, valid_item, |item| {
        item.item_id >= 10_000
            && !(10_000_000..11_000_000).contains(&item.item_id)
            && owner(item.guid) == mine
    });
    (!list.is_empty()).then_some(list)
}

/// Objets retirés (artéfact ou arme sacrifiés, dernier exemplaire dépensé) : une liste de guid, tous connus, avec pour
/// seul autre champ un petit nombre (le type de stockage). Une demande qui cite aussi un objet gardé (amélioration
/// d'artéfact : la cible seule, puis la nourriture en liste) est écartée, pour ne jamais retirer un objet à tort.
fn deletions(id: u16, data: &[u8], full: u16, mine: u32, exists: impl Fn(u64) -> bool) -> Option<Vec<u64>> {
    if full == 0 || mine == 0 || id == full {
        return None;
    }
    let message = Unk::parse_from_bytes(data).ok()?;
    let mut found: Option<Vec<u64>> = None;
    for (_, value) in message.unknown_fields().iter() {
        match value {
            LengthDelimited(bytes) => {
                let list = varints(bytes)?;
                if found.is_some() || list.is_empty() || !list.iter().all(|&g| owner(g) == mine && exists(g)) {
                    return None;
                }
                found = Some(list);
            }
            Varint(v) if owner(v) == mine => return None,
            Varint(_) => {}
            _ => return None,
        }
    }
    found
}

/// Niveau (4001) et élévation (1002) : les seules propriétés d'un perso que lit l'export.
const LEVEL: u32 = 4001;
const ASCENSION: u32 = 1002;

/// Une entrée `{1: propriété, 2: valeur}` de la liste des propriétés d'un perso (valeur absente : 0).
fn prop_entry(bytes: &[u8]) -> Option<(u32, i64)> {
    let entry = Unk::parse_from_bytes(bytes).ok()?;
    let (mut key, mut value) = (None, 0);
    for (number, v) in entry.unknown_fields().iter() {
        match (number, v) {
            (1, Varint(k)) => key = Some(u32::try_from(k).ok()?),
            (2, Varint(x)) => value = x as i64,
            _ => return None,
        }
    }
    Some((key?, value))
}

/// Niveau ou élévation d'un perso qui change : le guid d'un perso du compte, et une liste de propriétés en nombres
/// entiers. Les statistiques de combat ont la même forme, mais en nombres à virgule : elles sont écartées.
fn avatar_props(id: u16, data: &[u8], full: u16, exists: impl Fn(u64) -> bool) -> Option<(u64, Vec<(u32, i64)>)> {
    if full == 0 || id == full {
        return None;
    }
    let message = Unk::parse_from_bytes(data).ok()?;
    let mut guid = None;
    let mut props = Vec::new();
    for (_, value) in message.unknown_fields().iter() {
        match value {
            Varint(v) if exists(v) => {
                if guid.replace(v).is_some_and(|g| g != v) {
                    return None;
                }
            }
            LengthDelimited(bytes) => {
                if let Some((key, value)) = prop_entry(bytes) {
                    if key == LEVEL || key == ASCENSION {
                        props.push((key, value));
                    }
                }
            }
            _ => {}
        }
    }
    let plausible = |&(key, value): &(u32, i64)| match key {
        LEVEL => (1..=100).contains(&value),
        _ => (0..=6).contains(&value),
    };
    (!props.is_empty() && props.iter().all(plausible)).then_some((guid?, props))
}

/// Aptitude montée d'un cran : le guid d'un perso du compte, le numéro d'une de ses aptitudes (`skills` : ses aptitudes
/// et leur niveau connu), et le nouveau niveau parmi les petits nombres du message. Un niveau d'aptitude ne fait que
/// monter : seul un niveau plus haut que celui connu (15 au plus) compte, ce qui écarte la demande du joueur (elle cite
/// l'ancien niveau) et un message relu deux fois.
fn avatar_skill(
    id: u16,
    data: &[u8],
    full: u16,
    skills: impl Fn(u64) -> Option<HashMap<u32, u32>>,
) -> Option<(u64, u32, u32)> {
    if full == 0 || id == full {
        return None;
    }
    let message = Unk::parse_from_bytes(data).ok()?;
    let numbers: Vec<u64> = message
        .unknown_fields()
        .iter()
        .filter_map(|(_, v)| if let Varint(x) = v { Some(x) } else { None })
        .collect();
    let (guid, known) = numbers.iter().find_map(|&g| skills(g).map(|s| (g, s)))?;
    let (skill, level) = numbers
        .iter()
        .find_map(|&s| u32::try_from(s).ok().and_then(|s| known.get(&s).map(|&l| (s, l))))?;
    let new = numbers
        .iter()
        .filter_map(|&v| u32::try_from(v).ok())
        .filter(|&v| v > level && v <= 15)
        .max()?;
    Some((guid, skill, new))
}

pub fn avatar_prop_changes(id: u16, data: &[u8], exists: impl Fn(u64) -> bool) -> Option<(u64, Vec<(u32, i64)>)> {
    avatar_props(id, data, AVATARS_ID.load(Ordering::Relaxed), exists)
}

pub fn avatar_skill_change(
    id: u16,
    data: &[u8],
    skills: impl Fn(u64) -> Option<HashMap<u32, u32>>,
) -> Option<(u64, u32, u32)> {
    avatar_skill(id, data, AVATARS_ID.load(Ordering::Relaxed), skills)
}

pub fn item_changes(id: u16, data: &[u8]) -> Option<Vec<Item>> {
    changes(id, data, ITEMS_ID.load(Ordering::Relaxed), OWNER.load(Ordering::Relaxed))
}

pub fn item_deletions(id: u16, data: &[u8], exists: impl Fn(u64) -> bool) -> Option<Vec<u64>> {
    deletions(id, data, ITEMS_ID.load(Ordering::Relaxed), OWNER.load(Ordering::Relaxed), exists)
}

#[cfg(test)]
mod teyvin_tests {
    use super::*;
    use crate::r#gen::protos::{Material, PropValue};

    fn varint(mut value: u64, out: &mut Vec<u8>) {
        while value >= 0x80 {
            out.push(value as u8 | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    /// Un message dont le champ `field` répète ces éléments, précédé d'un champ numérique comme l'en-tête du jeu.
    fn packet<T: Message>(field: u64, list: &[T]) -> Vec<u8> {
        let mut out = vec![0x08, 0x01];
        for element in list {
            let bytes = element.write_to_bytes().unwrap();
            varint(field << 3 | 2, &mut out);
            varint(bytes.len() as u64, &mut out);
            out.extend(bytes);
        }
        out
    }

    fn item(id: u32) -> Item {
        let mut item = Item::new();
        item.item_id = id;
        item.guid = 1 << 40 | id as u64;
        let mut material = Material::new();
        material.count = 3;
        item.set_material(material);
        item
    }

    fn avatar(id: u32) -> AvatarInfo {
        let mut avatar = AvatarInfo::new();
        avatar.avatar_id = id;
        avatar.guid = 1 << 40 | id as u64;
        let mut level = PropValue::new();
        level.type_ = 4001;
        level.val = 90;
        avatar.prop_map.insert(4001, level);
        avatar
    }

    fn inventory(count: u32) -> Vec<Item> {
        (0..count).map(|i| item(100_000 + i)).collect()
    }

    fn items_of(id: u16, data: &[u8], learned: &AtomicU16) -> Option<Vec<Item>> {
        recognize(id, data, learned, MIN_ITEMS, "test", valid_item)
    }

    fn avatars_of(id: u16, data: &[u8], learned: &AtomicU16) -> Option<Vec<AvatarInfo>> {
        recognize(id, data, learned, MIN_AVATARS, "test", valid_avatar)
    }

    #[test]
    fn finds_the_inventory_under_any_field_number() {
        for field in [1, 5, 6, 9, 15, 200] {
            let learned = AtomicU16::new(0);
            assert_eq!(items_of(22160, &packet(field, &inventory(60)), &learned).unwrap().len(), 60);
            assert_eq!(learned.load(Ordering::Relaxed), 22160);
        }
    }

    #[test]
    fn finds_the_characters_under_any_field_number() {
        let list: Vec<_> = (0..40).map(|i| avatar(10_000_002 + i)).collect();
        for field in [1, 7, 14] {
            let learned = AtomicU16::new(0);
            assert_eq!(avatars_of(27799, &packet(field, &list), &learned).unwrap().len(), 40);
        }
    }

    #[test]
    fn ignores_partial_lists() {
        let learned = AtomicU16::new(0);
        assert!(items_of(1, &packet(6, &inventory(49)), &learned).is_none());
        assert_eq!(learned.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn ignores_other_data() {
        let learned = AtomicU16::new(0);
        // Forme des hauts faits : des nombres, sans détail d'objet
        let mut achievement = Item::new();
        achievement.item_id = 80014;
        achievement.guid = 3;
        assert!(items_of(1, &packet(6, &vec![achievement; 100]), &learned).is_none());

        assert!(avatars_of(1, &packet(6, &inventory(60)), &learned).is_none());
        let mut no_level = avatar(10_000_002);
        no_level.prop_map.clear();
        assert!(avatars_of(1, &packet(6, &vec![no_level; 60]), &learned).is_none());
        assert_eq!(learned.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn keeps_the_first_command_found() {
        let learned = AtomicU16::new(0);
        let data = packet(6, &inventory(60));
        assert!(items_of(22160, &data, &learned).is_some());
        assert!(items_of(1234, &data, &learned).is_none(), "autre commande, même forme : liste partielle");
        assert!(items_of(22160, &data, &learned).is_some(), "reconnexion : même commande");
    }

    // Mises à jour en continu : le compte des objets de test, `1 << 40 | id`, a pour propriétaire 256
    const FULL: u16 = 22160;
    const MINE: u32 = 256;

    /// Un message fait de nombres seuls (`(champ, valeur)`) et d'une liste compacte de nombres (`repeated uint64`).
    fn numbers(single: &[(u64, u64)], list: Option<(u64, &[u64])>) -> Vec<u8> {
        let mut out = Vec::new();
        for &(field, value) in single {
            varint(field << 3, &mut out);
            varint(value, &mut out);
        }
        if let Some((field, values)) = list {
            let mut packed = Vec::new();
            for &v in values {
                varint(v, &mut packed);
            }
            varint(field << 3 | 2, &mut out);
            varint(packed.len() as u64, &mut out);
            out.extend(packed);
        }
        out
    }

    #[test]
    fn learns_the_account_from_the_full_inventory() {
        let mut list = inventory(60);
        let mut other = item(100_500);
        other.guid = 7 << 32 | 1;
        list.push(other);
        assert_eq!(owner_of(&list), MINE);
    }

    #[test]
    fn reads_item_changes_of_this_account() {
        // Ramassage : un seul objet, son nouveau total, sous une autre commande que l'inventaire complet
        let data = packet(1, &[item(101_273)]);
        assert_eq!(changes(7608, &data, FULL, MINE).unwrap()[0].item_id, 101_273);
        assert!(changes(7608, &data, 0, MINE).is_none(), "pas avant l'inventaire de départ");
        assert!(changes(FULL, &data, FULL, MINE).is_none(), "l'inventaire complet se lit à part");
        assert!(changes(7608, &data, FULL, 9).is_none(), "objet d'un autre compte");
    }

    #[test]
    fn keeps_crystals_from_a_mixed_collection() {
        let mut crystal = item(112_147);
        let mut foreign = item(112_147);
        foreign.guid = 7 << 32 | 112_147;
        foreign.mut_material().count = 999;
        let mut stock = 39;
        for total in [40, 75, 75, 58] {
            crystal.mut_material().count = total;
            let data = packet(1, &[item(4), crystal.clone(), foreign.clone()]);
            if let Some(batch) = changes(7608, &data, FULL, MINE) {
                assert_eq!(batch.len(), 1);
                assert_eq!(batch[0].guid, crystal.guid);
                stock = batch[0].material().count;
            }
            assert_eq!(stock, total);
        }
        let other = packet(1, &[item(4), foreign]);
        assert!(changes(7608, &other, FULL, MINE).is_none());
    }

    #[test]
    fn keeps_all_three_rarities_and_flowers_when_another_list_is_longer() {
        let ids = [112_146, 112_147, 112_148, 100_012];
        let counts = [84, 21, 100, 8];
        let mut batch = vec![item(4)];
        for (id, count) in ids.into_iter().zip(counts) {
            let mut entry = item(id);
            entry.mut_material().count = count;
            batch.push(entry);
        }
        let mut data = packet(1, &batch);
        data.extend(packet(2, &vec![item(4); 6]));
        let result = changes(7608, &data, FULL, MINE).unwrap();
        assert_eq!(result.len(), ids.len());
        for (entry, (id, count)) in result.iter().zip(ids.into_iter().zip(counts)) {
            assert_eq!((entry.item_id, entry.material().count), (id, count));
        }
    }

    #[test]
    fn ignores_lookalike_items() {
        // Relevé sur le vrai jeu : des paquets de scène ont la forme d'objets (numéros 1, 2, 4…), et un perso n'est pas un objet
        let mut scene = item(4);
        scene.guid = 5 << 32 | 4;
        assert!(changes(4469, &packet(1, &[item(4)]), FULL, MINE).is_none());
        assert!(changes(4469, &packet(1, &[scene]), FULL, MINE).is_none());
        assert!(changes(1, &packet(1, &[item(10_000_046)]), FULL, MINE).is_none());
    }

    #[test]
    fn reads_deleted_items() {
        let gone = 1 << 40 | 48_514;
        // Comme sur le vrai jeu : le type de stockage, puis la liste des guid retirés
        let data = numbers(&[(1, 1)], Some((15, &[gone])));
        assert_eq!(deletions(24980, &data, FULL, MINE, |_| true), Some(vec![gone]));
        assert!(deletions(24980, &data, FULL, MINE, |g| g != gone).is_none(), "objet inconnu : rien à retirer");
        assert!(deletions(24980, &data, 0, MINE, |_| true).is_none(), "pas avant l'inventaire de départ");
        assert!(deletions(24980, &data, FULL, 9, |_| true).is_none(), "objets d'un autre compte");
    }

    #[test]
    fn never_deletes_an_item_that_is_kept() {
        // Demande d'amélioration : l'artéfact gardé seul, l'artéfact sacrifié en liste (c'est la notification qui le retire)
        let (kept, food) = (1 << 40 | 48_514, 1 << 40 | 77_544);
        let request = numbers(&[(2, kept)], Some((10, &[food])));
        assert!(deletions(27964, &request, FULL, MINE, |_| true).is_none());
        // Un objet changé (sous-message) n'est pas une liste de guid
        assert!(deletions(7608, &packet(1, &[item(101_273)]), FULL, MINE, |_| true).is_none());
        // Horodatage ou autre grand nombre seul : pas de liste, rien à retirer
        assert!(deletions(24007, &numbers(&[(6, 1_797_077_079_813)], None), FULL, MINE, |_| true).is_none());
    }

    // Persos, relevé avec Illuga (10000127) le 12/12/2026
    const AVATARS: u16 = 27799;
    const ILLUGA: u64 = 3_200_158_915_112_923_224;
    const ILLUGA_SKILL: u32 = 11271;

    /// Une liste de propriétés `{1: propriété, 2: valeur}` sous le champ 3, avec le guid du perso et l'en-tête.
    fn prop_notify(guid: u64, props: &[(u64, u64)]) -> Vec<u8> {
        let mut out = numbers(&[(5, guid), (3, 15921), (6, 1_797_082_765_481)], None);
        for &(key, value) in props {
            let entry = numbers(&[(1, key), (2, value)], None);
            varint(3 << 3 | 2, &mut out);
            varint(entry.len() as u64, &mut out);
            out.extend(entry);
        }
        out
    }

    fn illuga_skills(level: u32) -> impl Fn(u64) -> Option<HashMap<u32, u32>> {
        move |g| (g == ILLUGA).then(|| HashMap::from([(ILLUGA_SKILL, level), (11272, 1), (11275, 1)]))
    }

    #[test]
    fn reads_level_and_ascension() {
        let is_illuga = |g| g == ILLUGA;
        // Livres d'EXP : niveau 4 (l'EXP du niveau, 1001, n'est pas lue), puis élévation
        let level = prop_notify(ILLUGA, &[(1001, 975), (4001, 4)]);
        assert_eq!(avatar_props(561, &level, AVATARS, is_illuga), Some((ILLUGA, vec![(4001, 4)])));
        let ascension = prop_notify(ILLUGA, &[(1002, 1)]);
        assert_eq!(avatar_props(561, &ascension, AVATARS, is_illuga), Some((ILLUGA, vec![(1002, 1)])));
        assert!(avatar_props(561, &level, 0, is_illuga).is_none(), "pas avant la liste des persos");
        assert!(avatar_props(AVATARS, &level, AVATARS, is_illuga).is_none(), "la liste complète se lit à part");
        assert!(avatar_props(561, &level, AVATARS, |_| false).is_none(), "perso inconnu");
    }

    #[test]
    fn ignores_other_avatar_messages() {
        let is_illuga = |g| g == ILLUGA;
        // Statistiques de combat : même forme, valeurs à virgule
        let mut fight = numbers(&[(6, ILLUGA)], None);
        let entry = [0x08, 0xd0, 0x0f, 0x15, 0, 0, 0x9c, 0x44]; // {1: 2000, 2: 1251.0 en nombre à virgule}
        varint(14 << 3 | 2, &mut fight);
        varint(entry.len() as u64, &mut fight);
        fight.extend(entry);
        assert!(avatar_props(6762, &fight, AVATARS, is_illuga).is_none());
        // Seulement l'EXP, ou des valeurs impossibles
        assert!(avatar_props(561, &prop_notify(ILLUGA, &[(1001, 0)]), AVATARS, is_illuga).is_none());
        assert!(avatar_props(561, &prop_notify(ILLUGA, &[(4001, 500)]), AVATARS, is_illuga).is_none());
        assert!(avatar_props(561, &prop_notify(ILLUGA, &[(1002, 9)]), AVATARS, is_illuga).is_none());
    }

    #[test]
    fn reads_a_talent_level_up() {
        // Réponse du jeu : l'aptitude, le perso, l'ancien niveau (1) et le nouveau (2), avec l'en-tête
        let answer = numbers(&[(13, 11271), (6, 1_797_082_841_257), (11, ILLUGA), (3, 16137), (3, 1), (5, 2)], None);
        assert_eq!(avatar_skill(22610, &answer, AVATARS, illuga_skills(1)), Some((ILLUGA, ILLUGA_SKILL, 2)));
        assert!(avatar_skill(22610, &answer, AVATARS, illuga_skills(2)).is_none(), "déjà connu : rien à changer");
        assert!(avatar_skill(22610, &answer, 0, illuga_skills(1)).is_none(), "pas avant la liste des persos");
        // Demande du joueur : elle ne cite que l'ancien niveau
        let request = numbers(&[(12, ILLUGA), (6, 1_797_082_841_257), (6, 1), (3, 16137), (9, 11271)], None);
        assert!(avatar_skill(5959, &request, AVATARS, illuga_skills(1)).is_none());
        // Un autre perso, ou une aptitude d'un autre perso
        assert!(avatar_skill(22610, &answer, AVATARS, |_| None).is_none());
        let other = numbers(&[(13, 11152), (11, ILLUGA), (3, 1), (5, 2)], None);
        assert!(avatar_skill(22610, &other, AVATARS, illuga_skills(1)).is_none());
    }
}
