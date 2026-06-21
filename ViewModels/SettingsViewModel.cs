namespace Timora.ViewModels;

public class SettingsViewModel
{
    public string ThemeName { get; set; } = "DeepFocus";

    public bool EmailRemindersEnabled { get; set; } = true;

    public bool WeeklyDigestEnabled { get; set; } = false;
}
