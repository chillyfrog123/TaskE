fn main() {
    println!("cargo:rerun-if-changed=assets/TaskE.rc");
    println!("cargo:rerun-if-changed=assets/TaskE.ico");

    embed_resource::compile_for("assets/TaskE.rc", ["TaskE"], embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed TaskE's Windows icon");
}
