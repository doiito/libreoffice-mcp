#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[path = "allocator_workload/mod.rs"]
mod workload;

fn main() {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    lomcp_allocator_policy::configure();
    workload::run("mimalloc");
}
