[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[A-Za-z_][A-Za-z0-9_]*$')]
    [string]$Name
)

$ErrorActionPreference = 'Stop'

if ($null -ne [Environment]::GetEnvironmentVariable($Name, 'User')) {
    if ((Read-Host "Variable '$Name' exists. Type YES to overwrite") -cne 'YES') {
        return
    }
}

$inputValue = Read-Host "Enter the value for $Name" -AsSecureString
try {
    if ($inputValue.Length -eq 0) {
        throw 'The variable value must not be empty.'
    }

    $buffer = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($inputValue)
    try {
        [Environment]::SetEnvironmentVariable(
            $Name,
            [Runtime.InteropServices.Marshal]::PtrToStringBSTR($buffer),
            'User'
        )
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($buffer)
    }
} finally {
    $inputValue.Dispose()
}

Write-Host "Saved '$Name' for the current user. Restart the terminal or app to read it."
