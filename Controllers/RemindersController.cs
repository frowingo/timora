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
public sealed class RemindersController : Controller
{
    private readonly ApplicationDbContext _dbContext;
    private readonly UserManager<ApplicationUser> _userManager;

    public RemindersController(
        ApplicationDbContext dbContext,
        UserManager<ApplicationUser> userManager)
    {
        _dbContext = dbContext;
        _userManager = userManager;
    }

    [HttpPost]
    [ValidateAntiForgeryToken]
    public async Task<IActionResult> Create(ReminderFormViewModel model)
    {
        var user = await _userManager.GetUserAsync(User);
        if (user is null)
        {
            return Challenge();
        }

        var ownsProcess = await _dbContext.FocusProcesses
            .AnyAsync(process => process.Id == model.FocusProcessId && process.UserId == user.Id);

        if (!ownsProcess)
        {
            TempData["ToastError"] = "Süreç bulunamadı veya işlem yetkiniz yok.";
            return RedirectToAction("Index", "Processes");
        }

        var remindAtUtc = UserTimeZone.ToUtc(model.RemindAt, user.TimeZone);
        if (remindAtUtc <= DateTime.UtcNow)
        {
            ModelState.AddModelError(nameof(model.RemindAt), "Gönderim zamanı gelecekte olmalı.");
        }

        if (!ModelState.IsValid)
        {
            TempData["ToastError"] = string.Join(
                " ",
                ModelState.Values.SelectMany(value => value.Errors).Select(error => error.ErrorMessage));
            return RedirectToAction("Details", "Processes", new { id = model.FocusProcessId });
        }

        _dbContext.Reminders.Add(new Reminder
        {
            FocusProcessId = model.FocusProcessId,
            Email = model.Email.Trim(),
            Message = model.Message?.Trim(),
            RemindAtUtc = remindAtUtc,
            Status = ReminderStatus.Pending
        });

        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Hatırlatıcı planlandı.";
        return RedirectToAction("Details", "Processes", new { id = model.FocusProcessId });
    }

    [HttpPost]
    [ValidateAntiForgeryToken]
    public async Task<IActionResult> Retry(int id)
    {
        var userId = _userManager.GetUserId(User);
        if (userId is null)
        {
            return Challenge();
        }

        var reminder = await _dbContext.Reminders
            .Include(item => item.FocusProcess)
            .SingleOrDefaultAsync(item =>
                item.Id == id &&
                item.FocusProcess!.UserId == userId);

        if (reminder is null)
        {
            TempData["ToastError"] = "Hatırlatıcı bulunamadı.";
            return RedirectToAction("Index", "Processes");
        }

        reminder.Status = ReminderStatus.Pending;
        reminder.IsSent = false;
        reminder.LastError = null;
        reminder.RemindAtUtc = reminder.RemindAtUtc > DateTime.UtcNow
            ? reminder.RemindAtUtc
            : DateTime.UtcNow;

        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Hatırlatıcı yeniden gönderim kuyruğuna alındı.";
        return RedirectToAction("Details", "Processes", new { id = reminder.FocusProcessId });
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

        var reminder = await _dbContext.Reminders
            .Include(item => item.FocusProcess)
            .SingleOrDefaultAsync(item =>
                item.Id == id &&
                item.FocusProcess!.UserId == userId);

        if (reminder is null)
        {
            TempData["ToastError"] = "Hatırlatıcı bulunamadı.";
            return RedirectToAction("Index", "Processes");
        }

        var processId = reminder.FocusProcessId;
        _dbContext.Reminders.Remove(reminder);
        await _dbContext.SaveChangesAsync();
        TempData["ToastSuccess"] = "Hatırlatıcı silindi.";
        return RedirectToAction("Details", "Processes", new { id = processId });
    }
}
