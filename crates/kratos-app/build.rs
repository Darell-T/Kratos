const RESOURCE: &str = "assets/app/mori.rc";

fn main() {
    println!("cargo::rerun-if-changed={RESOURCE}");
    println!("cargo::rerun-if-changed=assets/app/mori.ico");
    embed_resource::compile(RESOURCE, embed_resource::NONE)
        .manifest_optional()
        .expect("the icon resource compiles");
}
