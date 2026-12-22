<?php

use App\Http\Controllers\UserController;
use App\Http\Controllers\Admin\ReportController;
use App\Http\Controllers\PhotoController;
use App\Http\Controllers\HealthController;
use Illuminate\Support\Facades\Route;

Route::get('/users', [UserController::class, 'index']);
Route::post('/users', 'UserController@store');
Route::get('/reports', [ReportController::class, 'index']);
Route::get('/health', HealthController::class);
Route::get('/closure', function () { return 1; });
Route::resource('photos', PhotoController::class);
Route::apiResource('comments', CommentController::class);
// Route::get('/old', [UserController::class, 'old']);
Route::get('/gone', [UserController::class, 'gone']);
