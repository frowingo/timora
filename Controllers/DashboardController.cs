using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Identity;
using Microsoft.AspNetCore.Mvc;
using Microsoft.EntityFrameworkCore;
using Timora.Data;
using Timora.Models;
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

        var processes = await _dbContext.FocusProcesses
            .Include(process => process.Reminders)
            .Where(process => process.UserId == user.Id)
            .OrderByDescending(process => process.CreatedAtUtc)
            .Take(6)
            .ToListAsync();

        var model = new DashboardViewModel
        {
            DisplayName = string.IsNullOrWhiteSpace(user.FullName) ? user.Email ?? "Timora" : user.FullName,
            ActiveProcesses = await _dbContext.FocusProcesses.CountAsync(process =>
                process.UserId == user.Id && process.Status != ProcessStatus.Completed),
            CompletedProcesses = await _dbContext.FocusProcesses.CountAsync(process =>
                process.UserId == user.Id && process.Status == ProcessStatus.Completed),
            UpcomingReminders = await _dbContext.Reminders.CountAsync(reminder =>
                reminder.FocusProcess!.UserId == user.Id && !reminder.IsSent && reminder.RemindAtUtc >= DateTime.UtcNow),
            Processes = processes
        };

        return View(model);
    }
}
