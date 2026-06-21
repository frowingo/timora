using System.ComponentModel.DataAnnotations;

namespace Timora.ViewModels;

public class ProfileViewModel
{
    [Required(ErrorMessage = "Ad soyad gerekli.")]
    [StringLength(80, ErrorMessage = "Ad soyad 80 karakteri geçemez.")]
    public string FullName { get; set; } = string.Empty;

    [Required(ErrorMessage = "E-posta adresi gerekli.")]
    [EmailAddress(ErrorMessage = "Geçerli bir e-posta adresi girin.")]
    public string Email { get; set; } = string.Empty;

    [Required(ErrorMessage = "Zaman dilimi gerekli.")]
    public string TimeZone { get; set; } = "Europe/Istanbul";
}
