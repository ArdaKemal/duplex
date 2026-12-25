use super::*;

const CORE: View = View {
    x: 0,
    y: 0,
    width: WIDTH,
    height: HEIGHT,
};

#[test]
fn built_in_rooms_leave_plenty_of_places() {
    for kind in Kind::ALL {
        let s = scene(kind);
        let order = s.plan.arrival_order();
        assert!(order.len() >= 60, "{kind:?}: {} free", order.len());
        let seats = order.iter().filter(|&&t| s.plan.lift(t) > 0).count();
        assert!(seats >= 8, "{kind:?}: {seats} seats");
        assert!(s.fronts.is_sorted_by_key(|f| f.row), "{kind:?}");
        for f in &s.fronts {
            // A front only covers what is behind its own row.
            let row_top = WALL + i32::from(f.row) * TILE as i32;
            assert!(f.image.rows().end <= row_top, "{kind:?} row {}", f.row);
        }
        assert_eq!(kind.thumbnail().pixels.len(), 160 * 100);
    }
}

#[test]
fn only_backgrounds_can_be_picked() {
    let rooms: Vec<Kind> = Kind::BACKGROUNDS
        .iter()
        .flat_map(|k| k.rooms())
        .copied()
        .collect();
    for kind in Kind::ALL {
        let picked = Kind::BACKGROUNDS.contains(&kind);
        assert_eq!(Kind::from_id(kind.id()).is_some(), picked, "{kind:?}");
        assert!(rooms.contains(&kind), "no way into {kind:?}");
    }
}

#[test]
fn pictures_fill_any_view_and_agree_where_they_overlap() {
    // Further out than any room is drawn.
    let wide = View {
        x: -900,
        y: -700,
        width: 2000,
        height: 1500,
    };
    for kind in Kind::ALL {
        let core = picture(kind, CORE);
        let wide = picture(kind, wide);
        assert!(wide.pixels.iter().all(|p| p[3] == 255), "{kind:?}");
        for y in core.rows() {
            for x in core.columns() {
                assert_eq!(core.get(x, y), wide.get(x, y), "{kind:?} {x},{y}");
            }
        }
    }
}
