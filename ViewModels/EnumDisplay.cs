using Timora.Models;

namespace Timora.ViewModels;

public static class EnumDisplay
{
    public static string Category(ProcessCategory category) => category switch
    {
        ProcessCategory.Work => "İş",
        ProcessCategory.Exam => "Sınav",
        ProcessCategory.Project => "Proje",
        _ => category.ToString()
    };

    public static string ProcessStatus(ProcessStatus status) => status switch
    {
        Models.ProcessStatus.Planned => "Planlandı",
        Models.ProcessStatus.InProgress => "Devam ediyor",
        Models.ProcessStatus.Waiting => "Bekliyor",
        Models.ProcessStatus.Completed => "Tamamlandı",
        _ => status.ToString()
    };

    public static string ReminderStatus(ReminderStatus status) => status switch
    {
        Models.ReminderStatus.Pending => "Bekliyor",
        Models.ReminderStatus.Sent => "Gönderildi",
        Models.ReminderStatus.Failed => "Hata",
        _ => status.ToString()
    };
}
