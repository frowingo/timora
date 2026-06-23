using System.ComponentModel.DataAnnotations;
using Timora.Models;

namespace Timora.ViewModels;

public sealed class ProcessFormViewModel
{
    public int Id { get; set; }

    [Required(ErrorMessage = "Başlık gerekli.")]
    [StringLength(120, ErrorMessage = "Başlık 120 karakteri geçemez.")]
    public string Title { get; set; } = string.Empty;

    [StringLength(800, ErrorMessage = "Açıklama 800 karakteri geçemez.")]
    public string? Description { get; set; }

    [Required(ErrorMessage = "Kategori gerekli.")]
    public ProcessCategory Category { get; set; } = ProcessCategory.Project;

    [Required(ErrorMessage = "Durum gerekli.")]
    public ProcessStatus Status { get; set; } = ProcessStatus.Planned;

    [Display(Name = "Bitiş tarihi")]
    [DataType(DataType.Date)]
    public DateTime? DueDate { get; set; }

    [Range(0, 100, ErrorMessage = "İlerleme 0 ile 100 arasında olmalı.")]
    public int ProgressPercent { get; set; }
}

public sealed class ProcessListItemViewModel
{
    public int Id { get; init; }
    public string Title { get; init; } = string.Empty;
    public ProcessCategory Category { get; init; }
    public ProcessStatus Status { get; init; }
    public int ProgressPercent { get; init; }
    public DateTime? DueDate { get; init; }
    public int? RemainingDays { get; init; }
}

public sealed class ProcessIndexViewModel
{
    public string? Search { get; set; }
    public ProcessStatus? Status { get; set; }
    public ProcessCategory? Category { get; set; }
    public string Sort { get; set; } = "newest";
    public PagedResult<ProcessListItemViewModel> Results { get; set; } = new();
}

public sealed class ProcessDetailsViewModel
{
    public int Id { get; init; }
    public string Title { get; init; } = string.Empty;
    public string? Description { get; init; }
    public ProcessCategory Category { get; init; }
    public ProcessStatus Status { get; init; }
    public int ProgressPercent { get; init; }
    public DateTime CreatedAt { get; init; }
    public DateTime? DueDate { get; init; }
    public IReadOnlyList<ReminderListItemViewModel> Reminders { get; init; } = [];
    public ReminderFormViewModel NewReminder { get; init; } = new();
}
