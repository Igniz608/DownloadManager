package com.igniz608.vortexdl.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

private val DarkClayColors = darkColorScheme(
    primary = Color(0xFF9E86D8),
    onPrimary = Color(0xFF1A1624),
    secondary = Color(0xFF56C296),
    onSecondary = Color(0xFF0E241B),
    background = Color(0xFF282B36),
    onBackground = Color(0xFFF0F2F7),
    surface = Color(0xFF323644),
    onSurface = Color(0xFFF0F2F7),
    surfaceVariant = Color(0xFF3D4252),
    onSurfaceVariant = Color(0xFFB7BECE),
    error = Color(0xFFE56B70),
)

private val MintClayColors = lightColorScheme(
    primary = Color(0xFF7B5AC8),
    onPrimary = Color.White,
    secondary = Color(0xFF2EA577),
    onSecondary = Color.White,
    background = Color(0xFFECEFF6),
    onBackground = Color(0xFF212633),
    surface = Color(0xFFF7F9FC),
    onSurface = Color(0xFF212633),
    surfaceVariant = Color(0xFFE3E7F0),
    onSurfaceVariant = Color(0xFF5A6275),
    error = Color(0xFFD64550),
)

@Composable
fun VortexTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    MaterialTheme(
        colorScheme = if (darkTheme) DarkClayColors else MintClayColors,
        content = content,
    )
}
