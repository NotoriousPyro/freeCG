from django.urls import path
from shop import views as shop_views

urlpatterns = [path("sold/", shop_views.archive)]
