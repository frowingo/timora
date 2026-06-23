using Microsoft.EntityFrameworkCore;
using Timora.Data;
using Timora.Models;

namespace Timora.Services;

public sealed class ReminderBackgroundService : BackgroundService
{
    private static readonly TimeSpan PollInterval = TimeSpan.FromMinutes(1);
    private readonly IServiceScopeFactory _scopeFactory;
    private readonly ILogger<ReminderBackgroundService> _logger;

    public ReminderBackgroundService(
        IServiceScopeFactory scopeFactory,
        ILogger<ReminderBackgroundService> logger)
    {
        _scopeFactory = scopeFactory;
        _logger = logger;
    }

    protected override async Task ExecuteAsync(CancellationToken stoppingToken)
    {
        await ProcessDueRemindersAsync(stoppingToken);

        using var timer = new PeriodicTimer(PollInterval);
        while (await timer.WaitForNextTickAsync(stoppingToken))
        {
            await ProcessDueRemindersAsync(stoppingToken);
        }
    }

    private async Task ProcessDueRemindersAsync(CancellationToken cancellationToken)
    {
        try
        {
            using var scope = _scopeFactory.CreateScope();
            var dbContext = scope.ServiceProvider.GetRequiredService<ApplicationDbContext>();
            var emailSender = scope.ServiceProvider.GetRequiredService<IEmailSender>();

            if (!emailSender.IsConfigured)
            {
                _logger.LogDebug("SMTP yapılandırılmadığı için hatırlatıcı kontrolü atlandı.");
                return;
            }

            var reminders = await dbContext.Reminders
                .Include(reminder => reminder.FocusProcess)
                .Where(reminder =>
                    reminder.Status == ReminderStatus.Pending &&
                    reminder.RemindAtUtc <= DateTime.UtcNow)
                .OrderBy(reminder => reminder.RemindAtUtc)
                .Take(25)
                .ToListAsync(cancellationToken);

            foreach (var reminder in reminders)
            {
                reminder.AttemptCount++;
                reminder.LastAttemptAtUtc = DateTime.UtcNow;

                try
                {
                    var processTitle = reminder.FocusProcess?.Title ?? "Sürecin";
                    await emailSender.SendAsync(
                        reminder.Email,
                        $"Timora hatırlatıcısı: {processTitle}",
                        reminder.Message ?? $"{processTitle} için planladığın hatırlatıcının zamanı geldi.",
                        cancellationToken);

                    reminder.IsSent = true;
                    reminder.Status = ReminderStatus.Sent;
                    reminder.LastError = null;
                }
                catch (Exception exception) when (exception is not OperationCanceledException)
                {
                    reminder.Status = ReminderStatus.Failed;
                    reminder.LastError = exception.Message;
                    _logger.LogError(exception, "Hatırlatıcı {ReminderId} gönderilemedi.", reminder.Id);
                }

                await dbContext.SaveChangesAsync(cancellationToken);
            }
        }
        catch (Exception exception) when (exception is not OperationCanceledException)
        {
            _logger.LogError(exception, "Hatırlatıcı arka plan görevi çalıştırılamadı.");
        }
    }
}
