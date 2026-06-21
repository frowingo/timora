using Microsoft.AspNetCore.Identity;

namespace Timora.Models;

public class ApplicationUser : IdentityUser
{
    public string? FullName { get; set; }

    public string TimeZone { get; set; } = "Europe/Istanbul";

    public string ThemeName { get; set; } = "DeepFocus";

    public DateTime CreatedAtUtc { get; set; } = DateTime.UtcNow;

    public ICollection<FocusProcess> FocusProcesses { get; set; } = new List<FocusProcess>();
}
