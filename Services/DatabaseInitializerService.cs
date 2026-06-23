using Microsoft.EntityFrameworkCore;
using Timora.Data;

namespace Timora.Services;

public sealed class DatabaseInitializerService : IHostedService
{
    private readonly IServiceScopeFactory _scopeFactory;

    public DatabaseInitializerService(IServiceScopeFactory scopeFactory)
    {
        _scopeFactory = scopeFactory;
    }

    public async Task StartAsync(CancellationToken cancellationToken)
    {
        using var scope = _scopeFactory.CreateScope();
        var dbContext = scope.ServiceProvider.GetRequiredService<ApplicationDbContext>();
        await dbContext.Database.MigrateAsync(cancellationToken);
        await IdentitySeed.SeedRolesAsync(scope.ServiceProvider);
    }

    public Task StopAsync(CancellationToken cancellationToken) => Task.CompletedTask;
}
