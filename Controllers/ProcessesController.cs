using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Identity;
using Microsoft.AspNetCore.Mvc;
using Microsoft.EntityFrameworkCore;
using Timora.Data;
using Timora.Models;
using Timora.Services;
using Timora.ViewModels;

namespace Timora.Controllers;

[Authorize]
public sealed class ProcessesController : Controller
{
    private const int PageSize = 10;
    private readonly ApplicationDbContext _dbContext;
    private readonly UserManager<ApplicationUser> _userManager;

    public ProcessesController(
        ApplicationDbContext dbContext,
        UserManager<ApplicationUser> userManager)
    {
        _dbContext = dbContext;
        _userManager = userManager;
    }

    [HttpGet]
    public async Task<IActionResult> Index(
        string? search,
        ProcessStatus? status,
        ProcessCategory? category,
        string sort = "newest",
        int page = 1)
    {
        var user = await GetCurrentUserAsync();
        if (user is null)
        {
            return Challenge();
        }

        page = Math.Max(page, 1);
        var query = _dbContext.FocusProcesses
            .AsNoTracking()
            .Where(process => process.UserId == user.Id);

        if (!string.IsNullOrWhiteSpace(search))
        {
            var term = search.Trim();
            query = query.Where(process => EF.Functions.ILike(process.Title, $"%{term}%"));
        }

        if (status.HasValue)
        {
            query = query.Where(process => process.Status == status.Value);
        }

        if (category.HasValue)
        {
            query = query.Where(process => process.Category == category.Value);
        }

        query = sort switch
        {
            "oldest" => query.OrderBy(process => process.CreatedAtUtc),
            "due" => query.OrderBy(process => process.DueDateUtc == null)
                .ThenBy(process => process.DueDateUtc),
            "progress" => query.OrderByDescending(process => process.ProgressPercent)
                .ThenByDescending(process => process.CreatedAtUtc),
            _ => query.OrderByDescending(process => process.CreatedAtUtc)
        };

        var totalCount = await query.CountAsync();
        var rows = await query
            .Skip((page - 1) * PageSize)
            .Take(PageSize)
            .Select(process => new
            {
                process.Id,
                process.Title,
                process.Category,
                process.Status,
                process.ProgressPercent,
                process.DueDateUtc
            })
            .ToListAsync();

        var localToday = UserTimeZone.ToLocal(DateTime.UtcNow, user.TimeZone).Date;
        var items = rows.Select(process =>
        {
            var dueDate = process.DueDateUtc.HasValue
                ? UserTimeZone.ToLocal(process.DueDateUtc.Value, user.TimeZone).Date
                : (DateTime?)null;

            return new ProcessListItemViewModel
            {
                Id = process.Id,
                Title = process.Title,
                Category = process.Category,
                Status = process.Status,
                ProgressPercent = process.ProgressPercent,
                DueDate = dueDate,
                RemainingDays = dueDate.HasValue ? (dueDate.Value - localToday).Days : null
            };
        }).ToList();

        return View(new ProcessIndexViewModel
        {
            Search = search,
            Status = status,
            Category = category,
            Sort = sort,
            Results = new PagedResult<ProcessListItemViewModel>
            {
                Items = items,
                Page = page,
                PageSize = PageSize,
                TotalCount = totalCount
            }
        });
    }

    [HttpGet]
    public IActionResult Create()
    {
        return View(new ProcessFormViewModel
        {
            DueDate = DateTime.Today.AddDays(7)
        });
    }

    [HttpPost]
    [ValidateAntiForgeryToken]
    public async Task<IActionResult> Create(ProcessFormViewModel model)
    {
        var user = await GetCurrentUserAsync();
        if (user is null)
        {
            return Challenge();
        }

        var localToday = UserTimeZone.ToLocal(DateTime.UtcNow, user.TimeZone).Date;
        if (model.DueDate.HasValue && model.DueDate.Value.Date < localToday)
        {
            ModelState.AddModelError(nameof(model.DueDate), "Yeni süreç için geçmiş bir tarih seçilemez.");
        }

        if (!ModelState.IsValid)
        {
            return View(model);
        }

        NormalizeProgressAndStatus(model);
        var process = new FocusProcess
        {
            UserId = user.Id,
            Title = model.Title.Trim(),
            Description = model.Description?.Trim(),
            Category = model.Category,
            Status = model.Status,
            ProgressPercent = model.ProgressPercent,
            DueDateUtc = model.DueDate.HasValue
                ? UserTimeZone.ToUtc(model.DueDate.Value.Date, user.TimeZone)
                : null
        };

        _dbContext.FocusProcesses.Add(process);
        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Süreç oluşturuldu.";
        return RedirectToAction(nameof(Details), new { id = process.Id });
    }

    [HttpGet]
    public async Task<IActionResult> Edit(int id)
    {
        var user = await GetCurrentUserAsync();
        if (user is null)
        {
            return Challenge();
        }

        var process = await _dbContext.FocusProcesses
            .AsNoTracking()
            .SingleOrDefaultAsync(item => item.Id == id && item.UserId == user.Id);

        if (process is null)
        {
            TempData["ToastError"] = "Süreç bulunamadı.";
            return RedirectToAction(nameof(Index));
        }

        return View(new ProcessFormViewModel
        {
            Id = process.Id,
            Title = process.Title,
            Description = process.Description,
            Category = process.Category,
            Status = process.Status,
            ProgressPercent = process.ProgressPercent,
            DueDate = process.DueDateUtc.HasValue
                ? UserTimeZone.ToLocal(process.DueDateUtc.Value, user.TimeZone).Date
                : null
        });
    }

    [HttpPost]
    [ValidateAntiForgeryToken]
    public async Task<IActionResult> Edit(int id, ProcessFormViewModel model)
    {
        if (id != model.Id)
        {
            return BadRequest();
        }

        var user = await GetCurrentUserAsync();
        if (user is null)
        {
            return Challenge();
        }

        if (!ModelState.IsValid)
        {
            return View(model);
        }

        var process = await _dbContext.FocusProcesses
            .SingleOrDefaultAsync(item => item.Id == id && item.UserId == user.Id);

        if (process is null)
        {
            TempData["ToastError"] = "Süreç bulunamadı.";
            return RedirectToAction(nameof(Index));
        }

        NormalizeProgressAndStatus(model);
        process.Title = model.Title.Trim();
        process.Description = model.Description?.Trim();
        process.Category = model.Category;
        process.Status = model.Status;
        process.ProgressPercent = model.ProgressPercent;
        process.DueDateUtc = model.DueDate.HasValue
            ? UserTimeZone.ToUtc(model.DueDate.Value.Date, user.TimeZone)
            : null;

        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Süreç güncellendi.";
        return RedirectToAction(nameof(Details), new { id });
    }

    [HttpGet]
    public async Task<IActionResult> Details(int id)
    {
        var user = await GetCurrentUserAsync();
        if (user is null)
        {
            return Challenge();
        }

        var process = await _dbContext.FocusProcesses
            .AsNoTracking()
            .Include(item => item.Reminders)
            .SingleOrDefaultAsync(item => item.Id == id && item.UserId == user.Id);

        if (process is null)
        {
            TempData["ToastError"] = "Süreç bulunamadı.";
            return RedirectToAction(nameof(Index));
        }

        var model = new ProcessDetailsViewModel
        {
            Id = process.Id,
            Title = process.Title,
            Description = process.Description,
            Category = process.Category,
            Status = process.Status,
            ProgressPercent = process.ProgressPercent,
            CreatedAt = UserTimeZone.ToLocal(process.CreatedAtUtc, user.TimeZone),
            DueDate = process.DueDateUtc.HasValue
                ? UserTimeZone.ToLocal(process.DueDateUtc.Value, user.TimeZone)
                : null,
            Reminders = process.Reminders
                .OrderBy(reminder => reminder.RemindAtUtc)
                .Select(reminder => new ReminderListItemViewModel
                {
                    Id = reminder.Id,
                    Email = reminder.Email,
                    Message = reminder.Message,
                    RemindAt = UserTimeZone.ToLocal(reminder.RemindAtUtc, user.TimeZone),
                    Status = reminder.Status,
                    AttemptCount = reminder.AttemptCount,
                    LastError = reminder.LastError
                })
                .ToList(),
            NewReminder = new ReminderFormViewModel
            {
                FocusProcessId = process.Id,
                Email = user.Email ?? string.Empty,
                RemindAt = UserTimeZone.ToLocal(DateTime.UtcNow.AddHours(1), user.TimeZone)
            }
        };

        return View(model);
    }

    [HttpPost]
    [ValidateAntiForgeryToken]
    public async Task<IActionResult> Delete(int id)
    {
        var userId = _userManager.GetUserId(User);
        if (userId is null)
        {
            return Challenge();
        }

        var process = await _dbContext.FocusProcesses
            .SingleOrDefaultAsync(item => item.Id == id && item.UserId == userId);

        if (process is null)
        {
            TempData["ToastError"] = "Süreç bulunamadı veya silme yetkiniz yok.";
            return RedirectToAction(nameof(Index));
        }

        _dbContext.FocusProcesses.Remove(process);
        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Süreç silindi.";
        return RedirectToAction(nameof(Index));
    }

    private async Task<ApplicationUser?> GetCurrentUserAsync() =>
        await _userManager.GetUserAsync(User);

    private static void NormalizeProgressAndStatus(ProcessFormViewModel model)
    {
        if (model.ProgressPercent == 100)
        {
            model.Status = ProcessStatus.Completed;
        }
        else if (model.Status == ProcessStatus.Completed)
        {
            model.ProgressPercent = 100;
        }
    }
}
