using Microsoft.AspNetCore.Identity.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore;
using Timora.Models;

namespace Timora.Data;

public class ApplicationDbContext : IdentityDbContext<ApplicationUser>
{
    public ApplicationDbContext(DbContextOptions<ApplicationDbContext> options)
        : base(options)
    {
    }

    public DbSet<FocusProcess> FocusProcesses => Set<FocusProcess>();

    public DbSet<Reminder> Reminders => Set<Reminder>();

    protected override void OnModelCreating(ModelBuilder builder)
    {
        base.OnModelCreating(builder);

        builder.Entity<FocusProcess>(entity =>
        {
            entity.Property(process => process.Title).HasMaxLength(120).IsRequired();
            entity.Property(process => process.Description).HasMaxLength(800);
            entity.Property(process => process.Category).HasConversion<string>().HasMaxLength(32);
            entity.Property(process => process.Status).HasConversion<string>().HasMaxLength(32);
            entity.HasIndex(process => new { process.UserId, process.CreatedAtUtc });
            entity.HasIndex(process => new { process.UserId, process.DueDateUtc });

            entity.HasOne(process => process.User)
                .WithMany(user => user.FocusProcesses)
                .HasForeignKey(process => process.UserId)
                .OnDelete(DeleteBehavior.Cascade);
        });

        builder.Entity<Reminder>(entity =>
        {
            entity.Property(reminder => reminder.Email).HasMaxLength(256).IsRequired();
            entity.Property(reminder => reminder.Message).HasMaxLength(500);
            entity.Property(reminder => reminder.Status).HasConversion<string>().HasMaxLength(32);
            entity.Property(reminder => reminder.LastError).HasMaxLength(1000);
            entity.HasIndex(reminder => new { reminder.Status, reminder.RemindAtUtc });

            entity.HasOne(reminder => reminder.FocusProcess)
                .WithMany(process => process.Reminders)
                .HasForeignKey(reminder => reminder.FocusProcessId)
                .OnDelete(DeleteBehavior.Cascade);
        });
    }
}
