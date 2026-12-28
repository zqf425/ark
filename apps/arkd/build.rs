#[path = "../../scripts/product_version.rs"]
mod product_version;

fn main() {
    product_version::emit("../../package.json");
}
