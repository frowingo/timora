namespace Timora.ViewModels;

public class DashboardViewModel
{
    public string DisplayName { get; set; } = "Timora";

    public int ActiveProcesses { get; set; }

    public int UpcomingReminders { get; set; }

    public int CompletedProcesses { get; set; }

    public IReadOnlyList<DashboardProcessItemViewModel> DueToday { get; set; } = [];

    public IReadOnlyList<DashboardProcessItemViewModel> DueThisWeek { get; set; } = [];

    public IReadOnlyList<DashboardProcessItemViewModel> Overdue { get; set; } = [];

    public IReadOnlyList<DashboardProcessItemViewModel> RecentProcesses { get; set; } = [];

    public IReadOnlyList<DashboardReminderItemViewModel> UpcomingReminderItems { get; set; } = [];
}

public sealed class DashboardProcessItemViewModel
{
    public int Id { get; init; }
    public string Title { get; init; } = string.Empty;
    public string Category { get; init; } = string.Empty;
    public int ProgressPercent { get; init; }
    public DateTime? DueDate { get; init; }
}

public sealed class DashboardReminderItemViewModel
{
    public int ProcessId { get; init; }
    public string ProcessTitle { get; init; } = string.Empty;
    public string Email { get; init; } = string.Empty;
    public DateTime RemindAt { get; init; }
}
