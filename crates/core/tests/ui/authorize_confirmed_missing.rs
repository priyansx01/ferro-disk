use ferrodisk_core::guard::{Guard, Mode};
use ferrodisk_core::identity::DiskIdentity;

fn writes_a_real_disk(id: &DiskIdentity) {
    let g = Guard::new(Mode::Normal);
    let _ = g.authorize_confirmed(id, "model", &[], "plan");
}

fn main() {
    let _ = writes_a_real_disk;
}
