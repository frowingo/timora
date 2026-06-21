using Timora.Models;

namespace Timora.ViewModels;

public class DashboardViewModel
{
    public string DisplayName { get; set; } = "Timora";

    public int ActiveProcesses { get; set; }

    public int UpcomingReminders { get; set; }

    public int CompletedProcesses { get; set; }

    public IReadOnlyList<FocusProcess> Processes { get; set; } = [];
}
