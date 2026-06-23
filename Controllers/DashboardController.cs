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
public class DashboardController : Controller
{
    private readonly ApplicationDbContext _dbContext;
    private readonly UserManager<ApplicationUser> _userManager;

    public DashboardController(ApplicationDbContext dbContext, UserManager<ApplicationUser> userManager)
    {
        _dbContext = dbContext;
        _userManager = userManager;
    }

    public async Task<IActionResult> Index()
    {
        var user = await _userManager.GetUserAsync(User);

        if (user is null)
        {
            return Challenge();
        }

        var localNow = UserTimeZone.ToLocal(DateTime.UtcNow, user.TimeZone);
        var todayRange = UserTimeZone.GetUtcDayRange(localNow.Date, user.TimeZone);
        var weekEndUtc = UserTimeZone.ToUtc(localNow.Date.AddDays(7), user.TimeZone);

        var activeQuery = _dbContext.FocusProcesses
            .AsNoTracking()
            .Where(process =>
                process.UserId == user.Id &&
                process.Status != ProcessStatus.Completed);

        var dueTodayRows = await activeQuery
            .Where(process =>
                process.DueDateUtc >= todayRange.StartUtc &&
                process.DueDateUtc < todayRange.EndUtc)
            .OrderBy(process => process.DueDateUtc)
            .Take(5)
            .Select(process => new DashboardProcessRow(
                process.Id,
                process.Title,
                process.Category,
                process.ProgressPercent,
                process.DueDateUtc))
            .ToListAsync();

        var dueThisWeekRows = await activeQuery
            .Where(process =>
                process.DueDateUtc >= todayRange.EndUtc &&
                process.DueDateUtc < weekEndUtc)
            .OrderBy(process => process.DueDateUtc)
            .Take(5)
            .Select(process => new DashboardProcessRow(
                process.Id,
                process.Title,
                process.Category,
                process.ProgressPercent,
                process.DueDateUtc))
            .ToListAsync();

        var overdueRows = await activeQuery
            .Where(process => process.DueDateUtc < todayRange.StartUtc)
            .OrderBy(process => process.DueDateUtc)
            .Take(5)
            .Select(process => new DashboardProcessRow(
                process.Id,
                process.Title,
                process.Category,
                process.ProgressPercent,
                process.DueDateUtc))
            .ToListAsync();

        var recentRows = await _dbContext.FocusProcesses
            .AsNoTracking()
            .Where(process => process.UserId == user.Id)
            .OrderByDescending(process => process.CreatedAtUtc)
            .Take(5)
            .Select(process => new DashboardProcessRow(
                process.Id,
                process.Title,
                process.Category,
                process.ProgressPercent,
                process.DueDateUtc))
            .ToListAsync();

        var upcomingReminderRows = await _dbContext.Reminders
            .AsNoTracking()
            .Where(reminder =>
                reminder.FocusProcess!.UserId == user.Id &&
                reminder.Status == ReminderStatus.Pending &&
                reminder.RemindAtUtc >= DateTime.UtcNow)
            .OrderBy(reminder => reminder.RemindAtUtc)
            .Take(5)
            .Select(reminder => new
            {
                reminder.FocusProcessId,
                ProcessTitle = reminder.FocusProcess!.Title,
                reminder.Email,
                reminder.RemindAtUtc
            })
            .ToListAsync();

        var model = new DashboardViewModel
        {
            DisplayName = string.IsNullOrWhiteSpace(user.FullName) ? user.Email ?? "Timora" : user.FullName,
            ActiveProcesses = await _dbContext.FocusProcesses.CountAsync(process =>
                process.UserId == user.Id && process.Status != ProcessStatus.Completed),
            CompletedProcesses = await _dbContext.FocusProcesses.CountAsync(process =>
                process.UserId == user.Id && process.Status == ProcessStatus.Completed),
            UpcomingReminders = await _dbContext.Reminders.CountAsync(reminder =>
                reminder.FocusProcess!.UserId == user.Id &&
                reminder.Status == ReminderStatus.Pending &&
                reminder.RemindAtUtc >= DateTime.UtcNow),
            DueToday = MapProcesses(dueTodayRows, user.TimeZone),
            DueThisWeek = MapProcesses(dueThisWeekRows, user.TimeZone),
            Overdue = MapProcesses(overdueRows, user.TimeZone),
            RecentProcesses = MapProcesses(recentRows, user.TimeZone),
            UpcomingReminderItems = upcomingReminderRows.Select(reminder => new DashboardReminderItemViewModel
            {
                ProcessId = reminder.FocusProcessId,
                ProcessTitle = reminder.ProcessTitle,
                Email = reminder.Email,
                RemindAt = UserTimeZone.ToLocal(reminder.RemindAtUtc, user.TimeZone)
            }).ToList()
        };

        return View(model);
    }

    private static IReadOnlyList<DashboardProcessItemViewModel> MapProcesses(
        IEnumerable<DashboardProcessRow> rows,
        string timeZoneId) =>
        rows.Select(process => new DashboardProcessItemViewModel
        {
            Id = process.Id,
            Title = process.Title,
            Category = EnumDisplay.Category(process.Category),
            ProgressPercent = process.ProgressPercent,
            DueDate = process.DueDateUtc.HasValue
                ? UserTimeZone.ToLocal(process.DueDateUtc.Value, timeZoneId)
                : null
        }).ToList();

    private sealed record DashboardProcessRow(
        int Id,
        string Title,
        ProcessCategory Category,
        int ProgressPercent,
        DateTime? DueDateUtc);
}
