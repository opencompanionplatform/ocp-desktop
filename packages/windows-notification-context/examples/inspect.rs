fn main() {
    let availability = ocp_windows_notification_context::query();
    let (dnd, session_unavailable) = availability.suppression();
    println!("WINDOWS_NOTIFICATION_CONTEXT={availability:?}");
    println!("SESSION_UNAVAILABLE={session_unavailable}");
    println!(
        "OS_INTERRUPTION_SUPPRESSION={}",
        if dnd || session_unavailable {
            "ACTIVE"
        } else {
            "INACTIVE"
        }
    );
}
