#[global_allocator]
static ALLOCATOR: std::alloc::System = std::alloc::System;

#[path = "allocator_workload/mod.rs"]
mod workload;

fn main() {
    workload::run("system");
}
