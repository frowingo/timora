namespace Timora.Models;

public class Reminder
{
    public int Id { get; set; }

    public int FocusProcessId { get; set; }

    public FocusProcess? FocusProcess { get; set; }

    public string Email { get; set; } = string.Empty;

    public string? Message { get; set; }

    public DateTime RemindAtUtc { get; set; }

    public bool IsSent { get; set; }

    public DateTime CreatedAtUtc { get; set; } = DateTime.UtcNow;
}
