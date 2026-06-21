namespace Timora.Models;

public class FocusProcess
{
    public int Id { get; set; }

    public string UserId { get; set; } = string.Empty;

    public ApplicationUser? User { get; set; }

    public string Title { get; set; } = string.Empty;

    public string? Description { get; set; }

    public ProcessCategory Category { get; set; } = ProcessCategory.Project;

    public ProcessStatus Status { get; set; } = ProcessStatus.Planned;

    public DateTime? DueDateUtc { get; set; }

    public int ProgressPercent { get; set; }

    public DateTime CreatedAtUtc { get; set; } = DateTime.UtcNow;

    public ICollection<Reminder> Reminders { get; set; } = new List<Reminder>();
}
