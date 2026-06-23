using System.ComponentModel.DataAnnotations;
using Timora.Models;

namespace Timora.ViewModels;

public sealed class ReminderFormViewModel
{
    public int FocusProcessId { get; set; }

    [Required(ErrorMessage = "E-posta adresi gerekli.")]
    [EmailAddress(ErrorMessage = "Geçerli bir e-posta adresi girin.")]
    [StringLength(256)]
    public string Email { get; set; } = string.Empty;

    [StringLength(500, ErrorMessage = "Mesaj 500 karakteri geçemez.")]
    public string? Message { get; set; }

    [Required(ErrorMessage = "Gönderim zamanı gerekli.")]
    [Display(Name = "Gönderim zamanı")]
    public DateTime RemindAt { get; set; }
}

public sealed class ReminderListItemViewModel
{
    public int Id { get; init; }
    public string Email { get; init; } = string.Empty;
    public string? Message { get; init; }
    public DateTime RemindAt { get; init; }
    public ReminderStatus Status { get; init; }
    public int AttemptCount { get; init; }
    public string? LastError { get; init; }
}
