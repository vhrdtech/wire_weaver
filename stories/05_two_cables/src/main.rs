//! The ground tool of story 05: it fires the burn wires while the cables break, and prints what happened.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // the simulated buses move tokio's clock themselves
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()?;
    let report = runtime.block_on(story_05_two_cables::run::<2>())?;
    for (cable, fired) in report.answers.iter().enumerate() {
        println!("cable {cable} cut during `burn`: answered, fired now: {fired}");
    }
    println!("burn(Mast) once more: fired now: {}", report.fired_again);
    println!("wires fired: {:?}, counted: {}", report.fired, report.burnt);
    Ok(())
}
